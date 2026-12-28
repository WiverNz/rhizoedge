#!/usr/bin/env python3
"""A consistent copy of a Hub database, honouring the photo backup setting.

    python scripts/database/hub-backup.py SOURCE.sqlite TARGET.sqlite

Copies with SQLite's online backup, so the Hub may keep running. When the
owner turned "photos in backups" off (`photo_settings.in_backup = 0`), the
copy keeps the photo records but not their bytes, and is vacuumed so the
pictures are really gone from the file. The source is only read.

Prints the photo choice and the sizes, never any content of the database.
"""
import sqlite3
import sys
from pathlib import Path


def backup(source: Path, target: Path) -> dict:
    if target.exists():
        raise SystemExit(f'{target} exists; choose a new name')
    src = sqlite3.connect(f'file:{source}?mode=ro', uri=True)
    dst = sqlite3.connect(target)
    with dst:
        src.backup(dst)
    src.close()
    row = None
    try:
        row = dst.execute('SELECT in_backup FROM photo_settings WHERE singleton=1').fetchone()
    except sqlite3.OperationalError:
        pass  # an older schema without the setting: photos stay in
    photos = row is None or row[0] == 1
    if not photos:
        with dst:
            dst.execute('DELETE FROM photo_data')
        dst.execute('VACUUM')
    assert dst.execute('PRAGMA integrity_check').fetchone() == ('ok',)
    dst.close()
    return {'photos': photos, 'bytes': target.stat().st_size}


if __name__ == '__main__':
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    result = backup(Path(sys.argv[1]), Path(sys.argv[2]))
    print(f"photos {'included' if result['photos'] else 'left out'}, {result['bytes']} bytes")
