#!/usr/bin/env python3
"""Serves ui/rhizo-ui/dist on a free local port while one command runs.

    python scripts/serve_dist.py -- python ui/rhizo-ui/tests/windows_interaction.py

The command gets `--url http://127.0.0.1:<port>/` appended. The port is chosen
by the system, so a running dashboard or WSL's relay is never taken over, and
the server lives in this process: it stops with it, no PID to look for.
"""
import functools
import http.server
import subprocess
import sys
import threading
from pathlib import Path

DIST = Path(__file__).resolve().parent.parent / 'ui/rhizo-ui/dist'


class Quiet(http.server.SimpleHTTPRequestHandler):
    extensions_map = {**http.server.SimpleHTTPRequestHandler.extensions_map,
                      '.wasm': 'application/wasm', '.js': 'text/javascript'}

    def log_message(self, *args):
        pass


def main() -> int:
    argv = sys.argv[1:]
    if argv[:1] == ['--']:
        argv = argv[1:]
    if not argv:
        print(__doc__, file=sys.stderr)
        return 2
    if not (DIST / 'index.html').exists():
        print(f'{DIST} has no build: run trunk build in ui/rhizo-ui', file=sys.stderr)
        return 1
    handler = functools.partial(Quiet, directory=str(DIST))
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f'http://127.0.0.1:{server.server_address[1]}/'
    try:
        return subprocess.run([*argv, '--url', url]).returncode
    finally:
        server.shutdown()


if __name__ == '__main__':
    sys.exit(main())
