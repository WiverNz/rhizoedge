#!/usr/bin/env python3
"""Set a node's power mode through the Hub API and judge its real sleep cycles.

    sleep_cycles.py set 30            # periodic deep sleep, 30 s
    sleep_cycles.py set continuous    # back to always on
    sleep_cycles.py watch --cycles 5  # follow 5 cycles live, then report
    sleep_cycles.py report --minutes 60

`set` always sends the pump disabled: the Hub does not store the pump's
calibration, so enabling it again takes a complete configuration from a person.
Reads the Hub API only; it never touches the serial port, which would reset the
board and end the run.

A cycle passes when a timer wake reached the Hub, the soil sensor read without
error, the broker acknowledged the telemetry, the Hub stored a soil reading from
that wake, and the node announced its next sleep. Exit code 0 means every cycle
passed and none was missed.
"""
import argparse
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import statistics
import sys
import time
import urllib.error
import urllib.request

EVENT_LIMIT = 500


def parse_time(text):
    return datetime.fromisoformat(text.replace('Z', '+00:00'))


def iso(when):
    return when.astimezone(timezone.utc).isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def judge(events, readings, now):
    """Turns Node events and stored soil reading times into judged cycles.

    `events` are oldest first; `readings` are Hub receipt times.
    """
    cycles, resets, notes = [], [], []
    woke = slept = None
    for event in events:
        at = parse_time(event['occurred_at'])
        detail = event.get('detail') or {}
        kind = event['kind']
        if kind == 'node_woke':
            woke = at
        elif kind == 'node_restart':
            resets.append({'at': iso(at), 'reason': detail.get('reason', 'unknown')})
        elif kind == 'node_wake_missed':
            notes.append(f'{iso(at)} the Hub declared a wake missed')
        elif kind == 'offline' and detail.get('reason') == 'connection_lost':
            notes.append(f'{iso(at)} connection lost while awake')
        if kind != 'node_slept' or 'power' not in detail:
            continue
        power, report = detail['power'], detail['power'].get('cycle') or {}
        cycle = {
            'slept_at': iso(at),
            'wake_reason': power.get('wake_reason'),
            'wake_count': report.get('wake_count'),
            'interval_s': power.get('wake_interval_seconds'),
            'awake_ms': power.get('awake_ms'),
            'slept_ms': report.get('slept_ms'),
            'wifi_ms': report.get('wifi_ms'),
            'mqtt_ms': report.get('mqtt_ms'),
            'sensor_errors': report.get('sensor_errors'),
            'rssi_dbm': detail.get('rssi_dbm'),
            'missed_before': 0,
            'problems': [],
        }
        if power.get('wake_reason') == 'timer':
            started = woke or at
            if slept and slept['wake_count'] is not None and report.get('wake_count') is not None:
                # The node counts its own wakes, so a gap is wakes that happened
                # without reaching the Hub. No gap and a late return would be a
                # timer fault instead.
                cycle['missed_before'] = max(0, report['wake_count'] - slept['wake_count'] - 1)
            if slept and woke:
                cycle['wake_to_hub_ms'] = round(
                    ((woke - parse_time(slept['slept_at'])).total_seconds()
                     - (slept['interval_s'] or 0)) * 1000)
            if cycle['missed_before']:
                cycle['last_failure'] = report.get('last_failure')
            if not report.get('telemetry_acked'):
                cycle['problems'].append('telemetry not acknowledged')
            if report.get('sensor_errors') != 0:
                cycle['problems'].append('soil sensor read failed')
            if not any(started - timedelta(seconds=1) <= r <= at + timedelta(seconds=2)
                       for r in readings):
                cycle['problems'].append('no soil reading stored by the Hub')
        cycles.append(cycle)
        slept, woke = cycle, None
    timer = [c for c in cycles if c['wake_reason'] == 'timer']
    late = None
    if slept and woke is None:
        due = parse_time(slept['slept_at']) + timedelta(seconds=slept['interval_s'] or 0)
        late = max(0.0, (now - due).total_seconds())
    return {
        'timer_cycles': timer,
        'passed': sum(not c['problems'] for c in timer),
        'failed': sum(bool(c['problems']) for c in timer),
        'missed': sum(c['missed_before'] for c in timer),
        'resets': resets,
        'notes': notes,
        'overdue_seconds': late,
    }


def spread(values):
    values = [v for v in values if v is not None]
    if not values:
        return 'n/a'
    return f'min {min(values)}, median {round(statistics.median(values))}, max {max(values)}'


def describe(cycle):
    if cycle['wake_reason'] != 'timer':
        return f"{cycle['slept_at']}  first sleep after {cycle['wake_reason']}"
    verdict = 'ok' if not cycle['problems'] else 'FAIL: ' + '; '.join(cycle['problems'])
    if cycle['missed_before']:
        verdict += (f" (after {cycle['missed_before']} wakes the Hub never heard; "
                    f"last failure: {cycle['last_failure']})")
    return (f"{cycle['slept_at']}  wake #{cycle['wake_count']}  slept {cycle['slept_ms']} ms  "
            f"wifi {cycle['wifi_ms']}  mqtt {cycle['mqtt_ms']}  awake {cycle['awake_ms']} ms  "
            f"rssi {cycle['rssi_dbm']}  {verdict}")


def print_summary(result):
    timer = result['timer_cycles']
    print(f"\n{result['passed']} passed, {result['failed']} failed, {result['missed']} missed")
    for label, key in (('wake to first Hub message, ms', 'wake_to_hub_ms'),
                       ('Wi-Fi ready, ms from start', 'wifi_ms'),
                       ('MQTT ready, ms from start', 'mqtt_ms'),
                       ('awake, ms', 'awake_ms'), ('measured sleep, ms', 'slept_ms')):
        print(f'  {label}: {spread(c.get(key) for c in timer)}')
    for reset in result['resets']:
        print(f"  RESET {reset['at']} reason {reset['reason']}: a cold boot during a run is lost "
              'power or a reset, not a failed timer. Check the power bank first.')
    for note in result['notes']:
        print(f'  {note}')
    if result['overdue_seconds'] and result['overdue_seconds'] > 60:
        print(f"  The node is {result['overdue_seconds']:.0f} s overdue. If it returns with reason "
              'cold_boot it lost power; if its wake number jumped it woke without a network.')


class Hub:
    def __init__(self, url, node):
        self.url = url.rstrip('/') + '/api/v1/nodes'
        self.node = node

    def call(self, path, body=None):
        request = urllib.request.Request(
            self.url + path, method='PUT' if body else 'GET',
            data=json.dumps(body).encode() if body else None,
            headers={'Content-Type': 'application/json'})
        try:
            with urllib.request.urlopen(request, timeout=10) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            raise SystemExit(f'Hub refused {path}: {error.code} {error.read().decode()}')
        except urllib.error.URLError as error:
            raise SystemExit(f'Hub is not reachable at {self.url}: {error.reason}')

    def pick(self):
        if not self.node:
            nodes = [d['node_id'] for d in self.call('')['nodes']]
            if len(nodes) != 1:
                raise SystemExit(f'Choose a node with --node: {", ".join(nodes) or "none"}')
            self.node = nodes[0]
        return self.call(f'/{self.node}')

    def judged(self, since):
        now = datetime.now(timezone.utc)
        events = self.call(f'/{self.node}/events?limit={EVENT_LIMIT}')['events'][::-1]
        if len(events) == EVENT_LIMIT and parse_time(events[0]['occurred_at']) > since:
            print(f'warning: only the last {EVENT_LIMIT} events are covered', file=sys.stderr)
        events = [e for e in events if parse_time(e['occurred_at']) >= since]
        minutes = min(1440, int((now - since).total_seconds() // 60) + 2)
        rows = self.call(f'/{self.node}/measurements/history?minutes={minutes}')
        readings = [parse_time(r['received_at']) for r in rows['measurements']
                    if r['kind'] == 'soil_moisture' and r.get('value') is not None]
        return judge(events, readings, now)


def set_mode(hub, mode):
    node = hub.pick()
    power = {'mode': 'always_on'}
    if mode != 'continuous':
        power = {'mode': 'battery', 'wake_interval_seconds': int(mode)}
    answer = hub.call(f'/{hub.node}/config', {
        'telemetry_interval_seconds': node['telemetry_interval_seconds'],
        'pump': {'ml_per_second': 1.0, 'enabled': False},
        'tank': {'min_percent': 15.0},
        'power': power,
    })
    print(json.dumps(answer))
    print('Sent, pump disabled. A sleeping node applies it at its next wake.')


def watch(hub, wanted, timeout_minutes):
    node = hub.pick()
    since = datetime.now(timezone.utc)
    deadline = time.monotonic() + timeout_minutes * 60
    print(f"{hub.node}: {node['connectivity']}, {node['power_mode']}, "
          f"interval {node['wake_interval_seconds']}. Waiting for {wanted} timer cycles.")
    shown = 0
    while True:
        result = hub.judged(since)
        timer = result['timer_cycles']
        for cycle in timer[shown:]:
            print(describe(cycle), flush=True)
        shown = len(timer)
        if shown >= wanted:
            return result, True
        if time.monotonic() >= deadline:
            print(f'Stopped after {timeout_minutes} minutes.')
            return result, False
        time.sleep(3)


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--url', default='http://127.0.0.1:8089')
    parser.add_argument('--node', help='needed only when the Hub knows several nodes')
    commands = parser.add_subparsers(dest='command', required=True)
    mode = commands.add_parser('set')
    mode.add_argument('mode', help='continuous, or the sleep in seconds (30 to 86400)')
    follow = commands.add_parser('watch')
    follow.add_argument('--cycles', type=int, default=5)
    follow.add_argument('--timeout', type=float, default=10, metavar='MINUTES')
    past = commands.add_parser('report')
    past.add_argument('--minutes', type=int, default=60)
    for command in (follow, past):
        command.add_argument('--json', type=Path, help='also write the evidence here')
    args = parser.parse_args()
    hub = Hub(args.url, args.node)
    if args.command == 'set':
        if args.mode != 'continuous' and not args.mode.isdigit():
            parser.error('mode is `continuous` or a number of seconds')
        set_mode(hub, args.mode)
        return 0
    if args.command == 'watch':
        result, complete = watch(hub, args.cycles, args.timeout)
    else:
        hub.pick()
        result = hub.judged(datetime.now(timezone.utc) - timedelta(minutes=args.minutes))
        complete = bool(result['timer_cycles'])
        for cycle in result['timer_cycles']:
            print(describe(cycle))
    print_summary(result)
    if args.json:
        args.json.write_text(json.dumps({'node': hub.node, **result}, indent=2) + '\n',
                             newline='\n')
    clean = not (result['failed'] or result['missed'] or result['resets'])
    return 0 if complete and clean else 1


if __name__ == '__main__':
    sys.exit(main())
