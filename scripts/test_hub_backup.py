#!/usr/bin/env python3
"""scripts/hub-backup.py keeps or drops photo bytes as the setting says."""
import importlib.util
import sqlite3
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location('hub_backup', Path(__file__).with_name('hub-backup.py'))
hub_backup = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(hub_backup)


def make(path: Path, in_backup: int | None) -> None:
    db = sqlite3.connect(path)
    db.executescript(
        'CREATE TABLE photos(photo_id TEXT PRIMARY KEY);'
        'CREATE TABLE photo_data(photo_id TEXT, variant TEXT, bytes BLOB);'
        "INSERT INTO photos VALUES('p');"
    )
    db.execute("INSERT INTO photo_data VALUES('p','full',?)", (b'x' * 200_000,))
    if in_backup is not None:
        db.execute('CREATE TABLE photo_settings(singleton INTEGER, in_backup INTEGER)')
        db.execute('INSERT INTO photo_settings VALUES(1,?)', (in_backup,))
    db.commit()
    db.close()


class HubBackup(unittest.TestCase):
    def test_the_setting_decides_and_the_source_is_untouched(self):
        with tempfile.TemporaryDirectory() as tmp:
            for setting, kept in ((1, True), (0, False), (None, True)):
                src, dst = Path(tmp, f's{setting}.sqlite'), Path(tmp, f'd{setting}.sqlite')
                make(src, setting)
                result = hub_backup.backup(src, dst)
                self.assertEqual(result['photos'], kept)
                db = sqlite3.connect(dst)
                self.assertEqual(db.execute('SELECT count(*) FROM photos').fetchone()[0], 1)
                self.assertEqual(db.execute('SELECT count(*) FROM photo_data').fetchone()[0], 1 if kept else 0)
                db.close()
                self.assertLess(dst.stat().st_size, 100_000) if not kept else None
                src_db = sqlite3.connect(src)
                self.assertEqual(src_db.execute('SELECT count(*) FROM photo_data').fetchone()[0], 1)
                src_db.close()
                with self.assertRaises(SystemExit):
                    hub_backup.backup(src, dst)


if __name__ == '__main__':
    unittest.main()
