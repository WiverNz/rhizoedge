#!/usr/bin/env python3
"""Starts, stops and reports the PeakTech P 4390 bridge to Bench Wiring.

    python scripts/bench/bench-dmm.py start     build if needed and start the bridge (no-op if it runs)
    python scripts/bench/bench-dmm.py stop      stop the bridge this script started
    python scripts/bench/bench-dmm.py status    process, meter lock and Bench Wiring state [--json]

Windows only: the meter is read natively on its COM port (docs/hardware/
peaktech-p4390.md). The bridge runs from a copy in local/bin, so a cargo build
of the working tree never meets a locked executable. Its process id is in
local/run/bench-dmm.pid and its log in local/logs/bench-dmm-bridge.log (ignored).

There is never a second process on the meter: `start` does nothing while the
recorded process lives, and bench-dmm itself refuses to run while another
instance holds its lock (exit 17). `stop` ends only the recorded process, and
only if it is bench-dmm.

Exit codes: 0 ok / running, 1 failure, 3 not running (status), 2 usage.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / 'local' / 'bin' / 'bench-dmm.exe'
PIDFILE = ROOT / 'local' / 'run' / 'bench-dmm.pid'
LOG = ROOT / 'local' / 'logs' / 'bench-dmm-bridge.log'
URL = os.environ.get('BENCH_WIRING_URL', 'http://localhost:8765')
EXE = 'bench-dmm.exe'


def lock_path():
    base = os.environ.get('LOCALAPPDATA') or os.environ.get('HOME') or ''
    return Path(base) / 'rhizo' / 'bench-dmm.lock'


def process_name(pid):
    """Image name of a live process, None if there is none."""
    out = subprocess.run(['tasklist', '/FI', f'PID eq {pid}', '/FO', 'CSV', '/NH'],
                         capture_output=True, text=True, check=False).stdout.strip()
    if not out.startswith('"'):
        return None
    return out.split('","')[0].strip('"')


def recorded_pid():
    try:
        pid = int(PIDFILE.read_text().strip())
    except (OSError, ValueError):
        return None
    return pid if process_name(pid) == EXE else None


def lock_held():
    """True while some bench-dmm holds the meter lock."""
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from shared.rhizo_lock import try_lock  # noqa: E402
    path = lock_path()
    if not path.exists():
        return False
    with open(path, 'r+b') as f:
        if try_lock(f):
            return False
    return True


def bench_wiring():
    try:
        with urllib.request.urlopen(URL + '/api/instruments/p4390/current', timeout=3) as r:
            return json.load(r)
    except (OSError, ValueError):
        return None


def build():
    """Release build, copied to local/bin while no bridge runs from it."""
    subprocess.run(['cargo', 'build', '--release', '--locked', '-p', 'bench-dmm'], cwd=ROOT, check=True)
    BIN.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / 'target' / 'release' / EXE, BIN)


def start(args):
    pid = recorded_pid()
    if pid:
        print(f'bridge already running, pid {pid}')
        return 0
    if lock_held():
        print('another bench-dmm holds the meter (not started by this script); stop it first', file=sys.stderr)
        return 1
    if not args.no_build or not BIN.exists():
        build()
    LOG.parent.mkdir(parents=True, exist_ok=True)
    PIDFILE.parent.mkdir(parents=True, exist_ok=True)
    log = open(LOG, 'ab')
    flags = subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.DETACHED_PROCESS
    proc = subprocess.Popen([str(BIN), 'bridge', '--url', URL], cwd=ROOT, stdout=log, stderr=log,
                            stdin=subprocess.DEVNULL, creationflags=flags)
    PIDFILE.write_text(f'{proc.pid}\n', newline='\n')
    time.sleep(2)
    if proc.poll() is not None:
        print(f'bridge exited at once with {proc.returncode}; see {LOG}', file=sys.stderr)
        PIDFILE.unlink(missing_ok=True)
        return 1
    print(f'bridge started, pid {proc.pid}, log {LOG.relative_to(ROOT)}')
    return 0


def stop(_args):
    pid = recorded_pid()
    if not pid:
        PIDFILE.unlink(missing_ok=True)
        print('bridge not running (started by this script)')
        return 0
    subprocess.run(['taskkill', '/PID', str(pid), '/F'], capture_output=True, check=False)
    PIDFILE.unlink(missing_ok=True)
    # Tell Bench Wiring at once rather than after its 10 s silence timeout.
    body = json.dumps({'status': 'disconnected', 'reason': 'bench-dmm bridge stopped'}).encode()
    req = urllib.request.Request(URL + '/api/instruments/p4390/readings', body, {'Content-Type': 'application/json'})
    try:
        urllib.request.urlopen(req, timeout=3).close()
    except OSError:
        pass
    print(f'bridge stopped, pid {pid}')
    return 0


def status(args):
    pid = recorded_pid()
    bw = bench_wiring()
    result = {
        'process': {'running': bool(pid), 'pid': pid},
        'meter_lock_held': lock_held(),
        'bench_wiring': None if bw is None else {
            'state': bw.get('state'), 'reason': bw.get('reason'), 'port': bw.get('port'),
            'bridge': bw.get('bridge'), 'display': (bw.get('reading') or {}).get('display'),
            'unit': (bw.get('reading') or {}).get('unit')},
    }
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        b = result['bench_wiring']
        print(f"bridge process: {'running, pid ' + str(pid) if pid else 'not running'}")
        print(f"meter lock:     {'held' if result['meter_lock_held'] else 'free'}")
        print('bench wiring:   ' + ('unreachable at ' + URL if b is None else
              f"{b['state']}{' · ' + b['port'] if b['port'] else ''}"
              f"{' · ' + str(b['display']) + ' ' + str(b['unit']) if b['display'] else ''}"
              f"{' · ' + b['reason'] if b['reason'] else ''}"))
    return 0 if pid else 3


def main(argv=None):
    if os.name != 'nt':
        print('bench-dmm.py runs on Windows: the meter is read on its COM port there', file=sys.stderr)
        return 2
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    sub = parser.add_subparsers(dest='command', required=True)
    s = sub.add_parser('start')
    s.add_argument('--no-build', action='store_true', help='use the copy in local/bin as it is')
    sub.add_parser('stop')
    st = sub.add_parser('status')
    st.add_argument('--json', action='store_true')
    args = parser.parse_args(argv)
    return {'start': start, 'stop': stop, 'status': status}[args.command](args)


if __name__ == '__main__':
    sys.exit(main())
