#!/usr/bin/env python3
"""Change the bench broker's accounts safely: a new Node, a new password.

Run in WSL (it calls docker):

    python3 scripts/mqtt/broker-accounts.py check            # build and test the new passwd, change nothing
    python3 scripts/mqtt/broker-accounts.py apply            # also install it, with a backup; no reload
    python3 scripts/mqtt/broker-accounts.py apply --reload   # and reload the broker (ask the owner first)

What it guards against (2026-12-27, docs/operations/local-bench.md):

* mosquitto 2.1.2 ends with exit 13 when a reload cannot open the password
  file, and a container signalled with `docker kill -s HUP` is "stopped by
  hand", so `restart: unless-stopped` does not bring it back. This script never
  uses `docker kill`; it sends HUP inside the container (`kill -HUP 1`).
* A bind mount follows the inode the container started with. A file replaced
  by a new inode is invisible to the running broker, so the new file is
  written in place, and the script checks that the container reads exactly the
  new bytes before any reload.

Steps: accounts from `.env` (the rules of gen-mosquitto-passwd.sh) -> a
candidate passwd -> a throwaway broker with it: every account logs in, a wrong
password is refused -> backup of the installed file -> written in place ->
the container's view checked -> optional reload -> every account logs in on
the running broker. Any failure after the install writes the backup back (and,
after a reload, reloads once more); nothing secret is printed.
"""
from __future__ import annotations

import argparse
import datetime
import hashlib
import os
import re
import secrets
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
IMAGE = os.environ.get('MOSQUITTO_IMAGE', 'eclipse-mosquitto:2')
NODE_ID = re.compile(r'^[a-z0-9][a-z0-9-]{1,30}[a-z0-9]$')


class Failure(Exception):
    """A step failed; the message says which and what was done about it."""


# ------------------------------------------------------------------ accounts

def read_env(path: Path) -> dict[str, str]:
    """`KEY=value` lines, the last one winning, quotes removed (as `get` in gen-mosquitto-passwd.sh)."""
    values: dict[str, str] = {}
    for raw in path.read_text(encoding='utf-8').splitlines():
        line = raw.strip()
        if not line or line.startswith('#') or '=' not in line:
            continue
        key, value = line.split('=', 1)
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in '"\'':
            value = value[1:-1]
        values[key.strip()] = value
    return values


def password_var(node_id: str) -> str:
    """RHIZO_<ID>_PASSWORD, as `node_password_var` in scripts/mqtt/node-accounts.sh."""
    return 'RHIZO_' + node_id.upper().replace('-', '_') + '_PASSWORD'


def accounts(env: dict[str, str]) -> list[tuple[str, str]]:
    """Every account the passwd must hold, in the order of gen-mosquitto-passwd.sh."""
    def real(key: str, value: str) -> str:
        if not value or value.startswith('change-me'):
            raise Failure(f'{key} is unset or still the placeholder from .env.example')
        return value

    hub = env.get('MQTT_USERNAME', '')
    if not hub:
        raise Failure('MQTT_USERNAME is not set')
    out = [(hub, real('MQTT_PASSWORD', env.get('MQTT_PASSWORD', '')))]
    seen = {hub}
    for part in env.get('NODE_IDS', '').split(','):
        node = part.strip()
        if not node:
            continue
        if not NODE_ID.match(node):
            raise Failure(f'NODE_IDS: `{node}` is not a valid Node ID')
        if node in seen:
            raise Failure(f'NODE_IDS: `{node}` is listed twice or is the Hub account')
        seen.add(node)
        var = password_var(node)
        out.append((node, real(var, env.get(var, ''))))
    ha = env.get('HOMEASSISTANT_MQTT_PASSWORD')
    if ha:
        out.append(('homeassistant', real('HOMEASSISTANT_MQTT_PASSWORD', ha)))
    return out


def probe_topic(user: str, hub_user: str) -> str:
    """A topic each account may subscribe to under deploy/mosquitto/aclfile."""
    if user == hub_user:
        return 'rhizo/v1/health/broker'
    if user == 'homeassistant':
        return 'homeassistant/status'
    return f'rhizo/v1/nodes/{user}/accounts-check'


# -------------------------------------------------------------------- docker

def run(args: list[str], stdin: bytes | None = None, check: bool = True) -> subprocess.CompletedProcess:
    done = subprocess.run(args, input=stdin, capture_output=True)
    if check and done.returncode != 0:
        raise Failure(f'{" ".join(args[:3])} failed: {done.stderr.decode(errors="replace").strip()[:300]}')
    return done


def make_passwd(pairs: list[tuple[str, str]]) -> bytes:
    """A passwd built by mosquitto_passwd in a throwaway container; secrets on stdin."""
    lines = ''.join(f'{u}\t{p}\n' for u, p in pairs).encode()
    script = (
        'set -e; rm -f /tmp/p; while IFS="$(printf "\\t")" read -r u p; do [ -n "$u" ] || continue; '
        'if [ -f /tmp/p ]; then mosquitto_passwd -b /tmp/p "$u" "$p"; '
        'else mosquitto_passwd -c -b /tmp/p "$u" "$p"; fi; done >/dev/null; cat /tmp/p'
    )
    out = run(['docker', 'run', '--rm', '-i', IMAGE, 'sh', '-c', script], stdin=lines).stdout
    if out.count(b'\n') != len(pairs):
        raise Failure('the candidate passwd does not hold every account')
    return out


def login(container: str, user: str, password: str, topic: str) -> bool:
    """One subscription with a random client id (never a Node's own), exit after the SUBACK."""
    script = 'IFS= read -r u; IFS= read -r p; IFS= read -r t; mosquitto_sub -h 127.0.0.1 -u "$u" -P "$p" -t "$t" -E -W 5'
    done = run(['docker', 'exec', '-i', container, 'sh', '-c', script],
               stdin=f'{user}\n{password}\n{topic}\n'.encode(), check=False)
    return done.returncode == 0


def logins(container: str, pairs: list[tuple[str, str]], hub_user: str) -> list[str]:
    """The accounts that could not log in."""
    return [u for u, p in pairs if not login(container, u, p, probe_topic(u, hub_user))]


def throwaway_check(candidate: bytes, config: Path, pairs: list[tuple[str, str]], hub_user: str) -> None:
    """Every account logs in on a broker that has only the candidate; a wrong password does not."""
    work = ROOT / 'local' / 'run' / 'broker-accounts'
    work.mkdir(parents=True, exist_ok=True)
    (work / 'passwd').write_bytes(candidate)
    name = f'broker-accounts-check-{os.getpid()}'
    run(['docker', 'run', '-d', '--name', name,
         '-v', f'{config / "mosquitto.conf"}:/mosquitto/config/mosquitto.conf:ro',
         '-v', f'{work / "passwd"}:/mosquitto/config/passwd:ro',
         '-v', f'{config / "aclfile"}:/mosquitto/config/aclfile:ro', IMAGE])
    try:
        wait_running(name)
        failed = logins(name, pairs, hub_user)
        if failed:
            raise Failure(f'on the throwaway broker these accounts could not log in: {", ".join(failed)}')
        if login(name, hub_user, secrets.token_urlsafe(18), probe_topic(hub_user, hub_user)):
            raise Failure('the throwaway broker accepted a wrong password')
    finally:
        run(['docker', 'rm', '-f', '-v', name], check=False)
        (work / 'passwd').unlink(missing_ok=True)


def state(container: str) -> str:
    return run(['docker', 'inspect', '-f', '{{.State.Status}}', container], check=False).stdout.decode().strip()


def wait_running(container: str, seconds: float = 10) -> None:
    end = time.time() + seconds
    while time.time() < end:
        logs = run(['docker', 'logs', '--tail', '50', container], check=False)
        if state(container) == 'running' and b'running' in logs.stdout + logs.stderr:
            return
        time.sleep(0.3)
    raise Failure(f'{container} is not running (state {state(container) or "unknown"})')


def container_sha(container: str) -> str:
    out = run(['docker', 'exec', '-u', 'mosquitto', container, 'sha256sum', '/mosquitto/config/passwd'], check=False)
    return out.stdout.decode().split(' ')[0] if out.returncode == 0 else ''


def reload_broker(container: str) -> None:
    """HUP inside the container: `docker kill` would turn the restart policy off."""
    since = run(['docker', 'exec', container, 'date', '+%s']).stdout.decode().strip()
    run(['docker', 'exec', container, 'kill', '-HUP', '1'])
    time.sleep(2)
    logs = run(['docker', 'logs', '--since', since, container], check=False)
    text = (logs.stdout + logs.stderr).decode(errors='replace')
    if state(container) != 'running' or 'Unable to open' in text or 'terminating' in text:
        raise Failure('the broker did not survive the reload')


# --------------------------------------------------------------------- steps

def write_in_place(path: Path, data: bytes) -> None:
    """Same inode, so a bind mount keeps seeing the file."""
    with open(path, 'r+b') as f:
        f.seek(0)
        f.write(data)
        f.truncate()
        f.flush()
        os.fsync(f.fileno())


def wait_seen(container: str, data: bytes, seconds: float = 10) -> bool:
    want = hashlib.sha256(data).hexdigest()
    end = time.time() + seconds
    while time.time() < end:
        if container_sha(container) == want:
            return True
        time.sleep(0.5)
    return False


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    ap.add_argument('mode', choices=['check', 'apply'])
    ap.add_argument('--reload', action='store_true', help='reload the broker after the install (ask the owner first)')
    ap.add_argument('--env', type=Path, default=ROOT / '.env')
    ap.add_argument('--passwd', type=Path, default=ROOT / 'deploy' / 'mosquitto' / 'passwd')
    ap.add_argument('--config', type=Path, default=ROOT / 'deploy' / 'mosquitto')
    ap.add_argument('--container', default='rhizo-edge-mosquitto-1')
    ap.add_argument('--backups', type=Path, default=ROOT / 'local' / 'backups')
    a = ap.parse_args(argv)
    fault = os.environ.get('BROKER_ACCOUNTS_FAULT', '')  # tests only: after_install

    try:
        env = read_env(a.env)
        pairs = accounts(env)
        hub = pairs[0][0]
        print(f'accounts: {", ".join(u for u, _ in pairs)}')
        candidate = make_passwd(pairs)
        throwaway_check(candidate, a.config, pairs, hub)
        print('candidate: every account logs in on a throwaway broker; a wrong password is refused')
        if a.mode == 'check':
            return 0

        if state(a.container) != 'running':
            raise Failure(f'{a.container} is not running; start it first, nothing was changed')
        old = a.passwd.read_bytes()
        if not wait_seen(a.container, old, 2):
            raise Failure(f'{a.container} does not read the file at {a.passwd} (a bind mount on an old inode?). '
                          'Nothing was changed; the container has to be recreated, with the owner\'s approval')
        a.backups.mkdir(parents=True, exist_ok=True)
        stamp = datetime.datetime.now().strftime('%Y%m%dT%H%M%S')
        backup = a.backups / f'passwd-{stamp}.bak'
        backup.write_bytes(old)
        print(f'backup: {backup}')
    except Failure as e:
        print(f'error: {e}', file=sys.stderr)
        return 1

    reloaded = False
    try:
        write_in_place(a.passwd, candidate)
        if fault == 'after_install':
            raise Failure('fault injected after the install (test)')
        if not wait_seen(a.container, candidate):
            raise Failure('the broker container does not see the new file')
        print('installed: the broker container reads the new file')
        if not a.reload:
            print('not reloaded: the running broker uses the new accounts after its next reload or start')
            return 0
        reloaded = True
        reload_broker(a.container)
        failed = logins(a.container, pairs, hub)
        if failed:
            raise Failure(f'after the reload these accounts could not log in: {", ".join(failed)}')
        print('reloaded: every account logs in on the running broker')
        return 0
    except Failure as e:
        print(f'error: {e}; restoring {backup.name}', file=sys.stderr)
        write_in_place(a.passwd, old)
        if reloaded:
            if state(a.container) != 'running':
                run(['docker', 'start', a.container], check=False)
            else:
                run(['docker', 'exec', a.container, 'kill', '-HUP', '1'], check=False)
        restored = wait_seen(a.container, old)
        print(f'rollback: {"done" if restored else "the container does not read the restored file"}; '
              f'broker {state(a.container) or "unknown"}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
