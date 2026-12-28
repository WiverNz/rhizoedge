#!/usr/bin/env python3
"""Which Hub routes the dashboard proxy forwards (MOD-08).

Reads the Hub's Axum routes from its source and the named matchers of
`ui/rhizo-ui/Caddyfile`, and answers, for a method and a path, whether Caddy
hands the request to the Hub. `scripts/tests/test_dashboard_exposure.py` compares
that with a reviewed table, so a new route or a widened matcher is a decision.

    python scripts/ui/dashboard_exposure.py   # every route and what Caddy forwards
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
HUB = ROOT / 'crates/hub/src'
CADDYFILE = ROOT / 'ui/rhizo-ui/Caddyfile'
METHODS = ('get', 'post', 'put', 'patch', 'delete')
METHODS_UPPER = tuple(m.upper() for m in METHODS)


def _call_end(text: str, start: int) -> int:
    """Index just past the parenthesis that closes the one opened at `start`."""
    depth, i, quoted = 0, start, False
    while i < len(text):
        c = text[i]
        if quoted:
            if c == '\\':
                i += 1
            elif c == '"':
                quoted = False
        elif c == '"':
            quoted = True
        elif c == '(':
            depth += 1
        elif c == ')':
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    raise ValueError('unbalanced parenthesis')


def hub_routes(root: pathlib.Path = HUB) -> dict[str, set[str]]:
    """Every `.route("path", ...)` in the Hub's non-test source: path to methods."""
    files = sorted(root.rglob('*.rs'))
    # Modules declared only for tests, by file: `#[cfg(test)] mod x;` or with
    # a `#[path = "..."]`. Their routes are fakes, never served.
    test_only = set()
    for f in files:
        text = f.read_text(encoding='utf-8')
        for m in re.finditer(r'#\[cfg\(test\)\]\s*((?:#\[[^\]]*\]\s*)*)mod (\w+);', text):
            path = re.search(r'#\[path\s*=\s*"([^"]+)"\]', m.group(1))
            test_only.add((f.parent / (path.group(1) if path else f'{m.group(2)}.rs')).resolve())
            test_only.add((f.parent / f.stem / f'{m.group(2)}.rs').resolve())
    routes: dict[str, set[str]] = {}
    for f in files:
        if 'test' in f.name or f.resolve() in test_only:
            continue
        text = f.read_text(encoding='utf-8')
        # Inline test modules come last in a file; their routes are not served.
        cut = text.find('#[cfg(test)]')
        if cut >= 0:
            text = text[:cut]
        for m in re.finditer(r'\.route\(\s*"([^"]+)"\s*,', text):
            end = _call_end(text, m.start() + len('.route'))
            body = text[m.end():end]
            found = {name.upper() for name in METHODS
                     if re.search(rf'(?<![A-Za-z_]){name}\(', body)}
            routes.setdefault(m.group(1), set()).update(found)
    return routes


def matchers(text: str | None = None) -> tuple[list, list]:
    """The (methods, regex) of each matcher Caddy imports, as (writes, reads).

    A matcher with a non-GET method is a write: Caddy forwards writes first and
    answers any other non-GET request with 405 before it looks at reads."""
    text = CADDYFILE.read_text(encoding='utf-8') if text is None else text
    blocks = {}
    for m in re.finditer(r'^\s*@(\w+)\s*\{(.*?)^\s*\}', text, re.S | re.M):
        method = re.search(r'^\s*method\s+(.+)$', m.group(2), re.M)
        regex = re.search(r'^\s*path_regexp\s+(\S+)\s*$', m.group(2), re.M)
        if method and regex:
            blocks[m.group(1)] = (set(method.group(1).split()), re.compile(regex.group(1)))
    imported = re.findall(r'^\s*import hub @(\w+)\s*$', text, re.M)
    writes, reads = [], []
    for name in imported:
        methods, regex = blocks[name]
        (reads if methods <= {'GET', 'HEAD'} else writes).append((methods, regex))
    return writes, reads


def forwarded(method: str, path: str, caddy=None) -> bool:
    """Whether the dashboard proxy hands this request to the Hub. Host and
    Origin conditions of the writes are taken as met: the dashboard's own page."""
    writes, reads = caddy or matchers()
    if any(method in ms and rx.fullmatch(path) for ms, rx in writes):
        return True
    if method not in ('GET', 'HEAD'):
        return False
    return any(method in ms and rx.fullmatch(path) for ms, rx in reads)


def main() -> int:
    caddy = matchers()
    for path, methods in sorted(hub_routes().items()):
        print(path, ' '.join(sorted(methods)))
    print(f'{len(hub_routes())} routes; {len(caddy[0])} write and {len(caddy[1])} read matchers')
    return 0


if __name__ == '__main__':
    sys.exit(main())
