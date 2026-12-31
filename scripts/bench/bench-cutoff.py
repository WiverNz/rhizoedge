#!/usr/bin/env python3
"""Records whether a power bank switches its output off under one load, with the P 4390.

    python scripts/bench/bench-cutoff.py RUN_ID --step STEP_ID --load-ma 30 \
        --from breakout:VBUS --to "R30:1" --timeout 300

The owner sets up the load of one walkthrough step (meter in series, DC mA)
and switches the bank on. This command reads the meter through the Bench
Wiring Instruments API, the bench-dmm bridge being the only reader of the
meter: it starts a series bound to the step, waits for a stable current, then
for the current to fall to zero, stops the series and saves it as a
measurement. It prints one JSON line and exits 0 if the output switched off, 2
if it stayed on until the timeout, 1 on failure (meter not live, wrong
function, HOLD/REL/MIN/MAX, a gap in the readings).

It never judges the step: "switched off after 41 s at 29.8 mA" is evidence,
the pass or fail is the walkthrough's. The meter gives about two readings a
second, so the delay is known to about a second and short dips are not seen.
"""
import argparse
import uuid
import json
import os
import sys
import time
import urllib.error
import urllib.request

URL = os.environ.get('BENCH_WIRING_URL', 'http://localhost:8765')
ON_MA = 2.0        # above this the output carries the load
OFF_MA = 0.5       # at or below this the output is off
OFF_FRAMES = 3     # consecutive frames at or below OFF_MA that make an off
STABLE_FRAMES = 4  # consecutive frames within 10 % that make the load stable
MAX_GAP_S = 3.0    # longer without a frame is a gap: the result is not used


def request(method, path, body=None, timeout=10):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(URL + path, data=data, method=method,
                                 headers={'Content-Type': 'application/json', 'Idempotency-Key': str(uuid.uuid4())})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        text = r.read()
        return json.loads(text) if text else None


def milliamps(current):
    """The live DC current in mA, or None with the reason it is unusable."""
    if current.get('state') != 'live':
        return None, 'meter ' + str(current.get('state'))
    r = current.get('reading') or {}
    if current.get('qualifiers'):
        return None, 'qualifiers ' + ','.join(current['qualifiers'])
    if r.get('function') != 'dc_current':
        return None, 'function ' + str(r.get('function'))
    if r.get('overload') or r.get('base_value') is None:
        return None, 'overload'
    return r['base_value'] * 1000.0, None


class Detector:
    """Turns (time, mA) samples into a result. Pure, for the tests."""

    def __init__(self):
        self.stable_since = None
        self.stable_ma = []
        self.on_window = []
        self.low = 0
        self.off_at = None
        self.last_t = None
        self.gap = False
        self.peak = 0.0

    def feed(self, t, ma):
        if self.last_t is not None and t - self.last_t > MAX_GAP_S:
            self.gap = True
        self.last_t = t
        if self.off_at is not None:
            return
        self.peak = max(self.peak, ma)
        if ma > ON_MA:
            self.low = 0
            self.on_window = (self.on_window + [ma])[-STABLE_FRAMES:]
            if self.stable_since is None and len(self.on_window) == STABLE_FRAMES:
                lo, hi = min(self.on_window), max(self.on_window)
                if hi <= lo * 1.1:
                    self.stable_since = t
            if self.stable_since is not None:
                self.stable_ma.append(ma)
        elif ma <= OFF_MA and self.stable_since is not None:
            self.low += 1
            if self.low >= OFF_FRAMES:
                self.off_at = t

    def result(self):
        if self.stable_since is None:
            return {'outcome': 'no_stable_load', 'peak_ma': round(self.peak, 2)}
        mean = sum(self.stable_ma) / len(self.stable_ma) if self.stable_ma else None
        out = {
            'outcome': 'switched_off' if self.off_at is not None else 'stayed_on',
            'load_ma': round(mean, 2) if mean is not None else None,
            'stable_from_s': round(self.stable_since, 1),
            'gap': self.gap,
        }
        if self.off_at is not None:
            out['off_after_s'] = round(self.off_at - self.stable_since, 1)
        return out


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument('run', type=lambda value: str(uuid.UUID(value)) if '-' in value else uuid.UUID(value).hex)
    p.add_argument('--step', required=True)
    p.add_argument('--load-ma', type=float, required=True, help='nominal load of the step')
    p.add_argument('--from', dest='src', required=True, help='contact the red lead is on')
    p.add_argument('--to', dest='dst', required=True, help='contact the black lead is on')
    p.add_argument('--timeout', type=float, default=300.0, help='seconds of stable load to wait for an off')
    a = p.parse_args(argv)
    try:
        _, why = milliamps(request('GET', '/api/instruments/p4390/current'))
        if why:
            raise RuntimeError(why + ' (meter in DC mA, live, no HOLD/REL: python scripts/bench/bench-dmm.py status)')
        diagram = request('GET', f'/api/runs/{a.run}')
        revision = diagram['revision']
        series = request('POST', '/api/instruments/p4390/series', {
            'label': f'power bank under {a.load_ma:g} mA',
            'source': {'run': a.run, 'step': a.step, 'revision': revision},
            'from': a.src, 'to': a.dst, 'power': 'on', 'probed': 'powered',
            'criterion': f'output off or on after {a.timeout:g} s of stable load',
        })
        sid = series['id']
    except (urllib.error.URLError, KeyError, RuntimeError, ValueError) as e:
        print(json.dumps({'error': str(e)}))
        return 1
    det, t0, problem = Detector(), time.monotonic(), None
    try:
        while True:
            t = time.monotonic() - t0
            ma, why = milliamps(request('GET', '/api/instruments/p4390/current'))
            if why:
                problem = why
                break
            det.feed(t, ma)
            if det.off_at is not None:
                break
            if det.stable_since is not None and t - det.stable_since >= a.timeout:
                break
            if det.stable_since is None and t >= 60:
                break
            time.sleep(0.5)
    finally:
        stats = request('POST', f'/api/instruments/p4390/series/{sid}/stop', {})
        saved = request('POST', f'/api/instruments/p4390/series/{sid}/measurement', {})
    out = det.result()
    out.update({'series': sid, 'measurement': (saved or {}).get('id'), 'nominal_ma': a.load_ma,
                'problem': problem, 'frames': (stats or {}).get('frames')})
    print(json.dumps(out))
    if problem or out['outcome'] == 'no_stable_load' or out.get('gap'):
        return 1
    return 0 if out['outcome'] == 'switched_off' else 2


if __name__ == '__main__':
    sys.exit(main())
