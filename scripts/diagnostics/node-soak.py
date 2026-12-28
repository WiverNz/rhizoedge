#!/usr/bin/env python3
"""Follow one Node through the Hub API for hours or days and summarise it.

    python scripts/diagnostics/node-soak.py node-86d3d4 --hours 72
    python scripts/diagnostics/node-soak.py node-86d3d4 --summary local/soak/node-86d3d4-<time>.jsonl

Every --every seconds (default 60) it records the Hub's view: state, status,
boot generation, uptime, power mode, wake count and reason, missed wakes,
free heap, Wi-Fi signal, configuration applied/desired, and the Node's active
alerts. Every --diag-every seconds (default 3600) it also asks for
diagnostics (reset reason, low heap mark, broker connections). Lines go to
local/soak/<node>-<time>.jsonl as they come, so a stopped run keeps what it
saw. At the end, or with --summary, it prints the counts that decide whether
the Node was stable: unexpected restarts (boot generation rising without a
timer wake), missed wakes, alerts seen, heap low mark and drift, signal range.

It reads only, except that a diagnostics request is a Hub command the Node
answers (no actuator, no setting). Default Hub: the bench at 127.0.0.1:8089.
"""
import argparse
import datetime as dt
import json
import sys
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def get(hub, path):
    with urllib.request.urlopen(hub + path, timeout=10) as r:
        return json.load(r)


def post(hub, path):
    req = urllib.request.Request(hub + path, method='POST', data=b'')
    with urllib.request.urlopen(req, timeout=10) as r:
        return json.load(r)


def sample(hub, node):
    """One line of the Hub's view of the Node."""
    h = get(hub, f'/api/v1/hardware/nodes/{node}')
    n = get(hub, f'/api/v1/nodes/{node}')
    alerts = [a['kind'] for a in get(hub, '/api/v1/alerts')
              if a.get('node_id') == node and a.get('state') == 'active']
    power = n.get('power') or {}
    cycle = power.get('cycle') or {}
    return {
        'at': dt.datetime.now(dt.timezone.utc).isoformat(timespec='seconds'),
        'state': h.get('state'), 'status': n.get('status'),
        'boot': h.get('boot_generation'), 'uptime_ms': h.get('uptime_ms'),
        'mode': power.get('mode'), 'wake_reason': power.get('wake_reason'),
        'wakes': cycle.get('wake_count'), 'failed_wakes': cycle.get('failed_wakes'),
        'missed': n.get('missed_wake_count'), 'heap': h.get('free_heap_bytes'),
        'rssi': h.get('rssi_dbm'), 'config': h.get('config'), 'alerts': alerts,
    }


def summarise(lines):
    """What decides stability, from the recorded lines."""
    rows = [r for r in lines if 'state' in r]
    diags = [r['diagnostics'] for r in lines if 'diagnostics' in r]
    if not rows:
        return {'samples': 0}
    restarts = 0
    for a, b in zip(rows, rows[1:]):
        if a.get('boot') is not None and b.get('boot') is not None and b['boot'] > a['boot'] \
                and b.get('wake_reason') != 'timer':
            restarts += 1
    heaps = [r['heap'] for r in rows if isinstance(r.get('heap'), int)]
    rssi = [r['rssi'] for r in rows if isinstance(r.get('rssi'), int)]
    alerts = sorted({a for r in rows for a in r.get('alerts', [])})
    return {
        'samples': len(rows), 'from': rows[0]['at'], 'to': rows[-1]['at'],
        'unexpected_restarts': restarts,
        'boot_generations': [rows[0].get('boot'), rows[-1].get('boot')],
        'max_missed_wakes': max((r.get('missed') or 0) for r in rows),
        'alerts_seen': alerts,
        'offline_samples': sum(1 for r in rows if r.get('state') == 'offline'),
        'heap_min': min(heaps) if heaps else None,
        'heap_first_last': [heaps[0], heaps[-1]] if heaps else None,
        'rssi_range': [min(rssi), max(rssi)] if rssi else None,
        'reset_reasons': sorted({d.get('reset_reason') for d in diags if d.get('reset_reason')}),
        'diagnostics': len(diags),
    }


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    ap.add_argument('node')
    ap.add_argument('--hours', type=float, default=24)
    ap.add_argument('--every', type=float, default=60)
    ap.add_argument('--diag-every', type=float, default=3600)
    ap.add_argument('--hub', default='http://127.0.0.1:8089')
    ap.add_argument('--summary', type=Path, help='summarise an existing file and exit')
    a = ap.parse_args(argv)
    if a.summary:
        lines = [json.loads(l) for l in a.summary.read_text(encoding='utf-8').splitlines() if l.strip()]
        print(json.dumps(summarise(lines), indent=1))
        return 0
    out = ROOT / 'local' / 'soak' / f'{a.node}-{dt.datetime.now():%Y%m%dT%H%M%S}.jsonl'
    out.parent.mkdir(parents=True, exist_ok=True)
    print(f'recording to {out}', flush=True)
    end = time.time() + a.hours * 3600
    next_diag = time.time()
    lines = []
    with out.open('a', encoding='utf-8', newline='\n') as f:
        try:
            while time.time() < end:
                try:
                    row = sample(a.hub, a.node)
                except Exception as e:  # the Hub may restart; keep going
                    row = {'at': dt.datetime.now(dt.timezone.utc).isoformat(timespec='seconds'), 'error': str(e)}
                if time.time() >= next_diag and row.get('state') == 'online':
                    try:
                        post(a.hub, f'/api/v1/nodes/{a.node}/diagnostics')
                        time.sleep(5)
                        d = get(a.hub, f'/api/v1/nodes/{a.node}/diagnostics')
                        d = d.get('diagnostics') or d
                        d.pop('logs', None)
                        lines.append({'diagnostics': d})
                        f.write(json.dumps({'at': row['at'], 'diagnostics': d}) + '\n')
                        next_diag = time.time() + a.diag_every
                    except Exception as e:
                        row['diag_error'] = str(e)
                lines.append(row)
                f.write(json.dumps(row) + '\n')
                f.flush()
                time.sleep(a.every)
        except KeyboardInterrupt:
            pass
    print(json.dumps(summarise(lines), indent=1))
    return 0


if __name__ == '__main__':
    sys.exit(main())
