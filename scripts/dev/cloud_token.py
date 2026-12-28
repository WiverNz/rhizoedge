#!/usr/bin/env python3
"""Create the secrets of the local bench's Cloud (PRD 132, ADR-028).

    python scripts/dev/cloud_token.py            create both files once
    python scripts/dev/cloud_token.py --rotate   replace the Hub-Cloud token

local/secrets/cloud.env holds one random token twice, as RHIZO_CLOUD__API_TOKEN
for the Cloud API and RHIZO_HUB__CLOUD__TOKEN for the Hub; Compose gives it to
those two services only. local/secrets/postgres.env holds a random PostgreSQL
password and the matching RHIZO_CLOUD__DATABASE_URL, for PostgreSQL and the
Cloud API only. Nothing is printed. After --rotate, recreate both services:
docker compose ... up -d --force-recreate hub cloud-api
A new database password for an existing volume also needs ALTER USER; see
docs/operations/local-bench.md.
"""
import argparse
import os
import secrets
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT = ROOT / 'local' / 'secrets' / 'cloud.env'
KEYS = ('RHIZO_CLOUD__API_TOKEN', 'RHIZO_HUB__CLOUD__TOKEN')
DATABASE = 'postgres.env'
DB_USER = DB_NAME = "rhizo"
HEADER = '# Created by scripts/dev/cloud_token.py. A secret: never print or commit it.\n'


def complete(path: Path) -> bool:
    """Whether the file sets both keys to the same, non-empty value."""
    if not path.exists():
        return False
    values = {}
    for line in path.read_text(encoding='utf-8').splitlines():
        key, _, value = line.partition('=')
        values[key.strip()] = value.strip()
    first = values.get(KEYS[0], '')
    return bool(first) and all(values.get(k) == first for k in KEYS)


def secret_file(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, 'w', encoding='utf-8', newline='\n') as f:
        f.write(HEADER + text)


def write(path: Path) -> None:
    token = secrets.token_urlsafe(32)
    secret_file(path, ''.join(f'{k}={token}\n' for k in KEYS))


def database(path: Path) -> bool:
    """Writes the database password once. Returns whether it was created."""
    if path.exists():
        return False
    password = secrets.token_urlsafe(32)
    url = f'postgres://{DB_USER}:{password}@postgres:5432/{DB_NAME}'
    secret_file(path, f'POSTGRES_PASSWORD={password}\nRHIZO_CLOUD__DATABASE_URL={url}\n')
    return True


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--rotate', action='store_true', help='replace an existing token')
    parser.add_argument('--path', type=Path, default=DEFAULT, help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    db = args.path.with_name(DATABASE)
    print(f'{"created" if database(db) else "kept"}: {db} (password not shown)')
    if complete(args.path) and not args.rotate:
        print(f'kept: {args.path} already holds a token')
        return 0
    write(args.path)
    print(f'created: {args.path} (token not shown)')
    return 0


if __name__ == '__main__':
    sys.exit(main())
