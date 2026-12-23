#!/usr/bin/env python3
"""Create the token Hub and Cloud share for plant photos (PRD 132).

    python scripts/cloud_token.py            create local/secrets/cloud.env once
    python scripts/cloud_token.py --rotate   replace the token

The file holds the same random value twice, as RHIZO_CLOUD__API_TOKEN for the
Cloud API and RHIZO_HUB__CLOUD__TOKEN for the Hub; Compose gives it to those two
services only. The token is never printed. After --rotate, recreate both:
docker compose ... up -d --force-recreate hub cloud-api
"""
import argparse
import os
import secrets
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT = ROOT / 'local' / 'secrets' / 'cloud.env'
KEYS = ('RHIZO_CLOUD__API_TOKEN', 'RHIZO_HUB__CLOUD__TOKEN')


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


def write(path: Path) -> None:
    token = secrets.token_urlsafe(32)
    path.parent.mkdir(parents=True, exist_ok=True)
    text = '# Created by scripts/cloud_token.py. A secret: never print or commit it.\n'
    text += ''.join(f'{k}={token}\n' for k in KEYS)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, 'w', encoding='utf-8', newline='\n') as f:
        f.write(text)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--rotate', action='store_true', help='replace an existing token')
    parser.add_argument('--path', type=Path, default=DEFAULT, help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    if complete(args.path) and not args.rotate:
        print(f'kept: {args.path} already holds a token')
        return 0
    write(args.path)
    print(f'created: {args.path} (token not shown)')
    return 0


if __name__ == '__main__':
    sys.exit(main())
