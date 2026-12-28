#!/usr/bin/env python3
"""Waits until the person marks a step or action done in a Bench Wiring walkthrough.

    python scripts/bench/bench-wait.py m11-pump-first-dose --step 5        # wait for step 5 (or one of its actions)
    python scripts/bench/bench-wait.py m11-pump-first-dose                 # wait for any new mark
    python scripts/bench/bench-wait.py p4390-decoder-check --step 2 --action 1

An agent runs this in the background after giving the owner a physical
action; the command ends when the owner presses Space or "Done" in the editor,
so the owner never has to type "done". It prints one JSON line with what was
marked and exits 0; 3 on timeout, 1 on failure.

It uses the long-poll `GET /api/files/<slug>/progress/wait?since=<revision>`
when the server offers it: 204 means no mark yet (the ETag carries the
revision), 200 lists the marks with who set them, and marks by an agent are
skipped. When the answer has no unbroken chain of marks (`marksOnly` false),
or the server has no such route, it diffs the marks of `GET /api/files/<slug>`
itself, once a second.
"""
import argparse
import json
import os
import sys
import time
import urllib.error
import urllib.request

URL = os.environ.get('BENCH_WIRING_URL', 'http://localhost:8765')


def marks(diagram):
    """{(step, action|None): True} for every mark in a diagram, counted from 1."""
    out = {}
    for i, s in enumerate(diagram.get('steps', []), 1):
        if s.get('completed'):
            out[(i, None)] = True
        for j, a in enumerate(s.get('actions') or [], 1):
            if a.get('completed'):
                out[(i, j)] = True
    return out


def new_marks(before, after, step=None, action=None):
    """Marks set since `before`, filtered to the step/action waited for, in order."""
    found = sorted(k for k in after if k not in before)
    if step is not None:
        found = [k for k in found if k[0] == step]
    if action is not None:
        found = [k for k in found if k[1] == action]
    return found


def get(path, timeout=5):
    with urllib.request.urlopen(URL + path, timeout=timeout) as r:
        return json.load(r)


def wait_long_poll(slug, since, timeout):
    """One long-poll round: ('event', body), ('timeout', revision) or None if the
    server does not offer it."""
    url = f'{URL}/api/files/{slug}/progress/wait?since={since}&timeout={int(timeout)}'
    try:
        with urllib.request.urlopen(url, timeout=timeout + 5) as r:
            if r.status == 204:
                return 'timeout', (r.headers.get('ETag') or '').strip('"') or since
            return 'event', json.load(r)
    except urllib.error.HTTPError as e:
        if e.code in (404, 405):
            return None
        raise


def from_log(event, step, action, include_agent):
    """Matching (step, action) marks from a long-poll answer whose chain is complete."""
    found = []
    for m in event.get('marks') or []:
        if not m.get('completed') or (m.get('by') == 'agent' and not include_agent):
            continue
        key = (m['step'], m.get('action'))
        if (step is None or key[0] == step) and (action is None or key[1] == action):
            found.append((key, m.get('by')))
    return found


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    p.add_argument('slug')
    p.add_argument('--step', type=int, help='one-based step to wait for')
    p.add_argument('--action', type=int, help='one-based action within --step')
    p.add_argument('--timeout', type=float, default=1800, help='seconds, default 30 min')
    p.add_argument('--include-agent', action='store_true', help='also end on marks an agent set')
    a = p.parse_args(argv)
    if a.action is not None and a.step is None:
        p.error('--action needs --step')
    sys.stdout.reconfigure(encoding='utf-8')
    end = time.time() + a.timeout
    try:
        first = get(f'/api/files/{a.slug}')
    except (OSError, ValueError) as e:
        print(json.dumps({'status': 'failed', 'message': f'Bench Wiring unreachable: {e}'}))
        return 1
    revision, before = first['revision'], marks(first['diagram'])
    long_poll = True
    while time.time() < end:
        left = max(1, min(60, end - time.time()))
        answer = None
        if long_poll:
            try:
                answer = wait_long_poll(a.slug, revision, left)
            except (OSError, ValueError):
                answer = None
            if answer is None:
                long_poll = False
        if answer and answer[0] == 'timeout':
            revision = answer[1]
            continue
        if answer is None:
            time.sleep(1)
        event = answer[1] if answer else None
        try:
            cur = get(f'/api/files/{a.slug}')
        except (OSError, ValueError):
            continue
        if cur['revision'] == revision:
            continue
        after = marks(cur['diagram'])
        if event and event.get('marksOnly'):
            hits = from_log(event, a.step, a.action, a.include_agent)
        else:
            # No complete log (polling, an edit on disk, a restart): diff the marks.
            hits = [(k, 'unknown') for k in new_marks(before, after, a.step, a.action)]
        revision, before = cur['revision'], after
        if hits:
            steps = cur['diagram']['steps']
            (s, act), by = hits[-1]
            print(json.dumps({
                'status': 'marked', 'slug': a.slug, 'step': s, 'action': act, 'by': by or 'unknown',
                'title': steps[s - 1].get('title'), 'revision': cur['revision'],
                'all': [{'step': k[0], 'action': k[1], 'by': b} for k, b in hits],
            }, ensure_ascii=False))
            return 0
    print(json.dumps({'status': 'timeout', 'slug': a.slug, 'step': a.step, 'action': a.action}))
    return 3


if __name__ == '__main__':
    sys.exit(main())
