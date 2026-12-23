#!/usr/bin/env python3
"""scripts/addobjects.py adds objects, rebuilds changed tables, keeps rows."""
import hashlib
import importlib.util
import sqlite3
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location('addobjects', Path(__file__).with_name('addobjects.py'))
addobjects = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(addobjects)

OLD = b"""CREATE TABLE nodes (node_id TEXT PRIMARY KEY);
CREATE TABLE lights (node_id TEXT NOT NULL REFERENCES nodes(node_id), mode TEXT NOT NULL CHECK (mode IN ('off','manual')));
CREATE INDEX idx_lights ON lights(node_id);
"""
NEW = b"""CREATE TABLE nodes (node_id TEXT PRIMARY KEY);
CREATE TABLE lights (node_id TEXT NOT NULL REFERENCES nodes(node_id), mode TEXT NOT NULL CHECK (mode IN ('off','manual','adaptive')), source TEXT NOT NULL DEFAULT 'manual');
CREATE INDEX idx_lights ON lights(node_id);
CREATE TABLE cameras (camera_id TEXT PRIMARY KEY);
"""


def live(path, baseline):
    db = sqlite3.connect(path)
    db.executescript(baseline.decode())
    db.execute("CREATE TABLE _sqlx_migrations(version INTEGER, success INTEGER, checksum BLOB)")
    db.execute("INSERT INTO _sqlx_migrations VALUES(1,1,?)", (hashlib.sha384(baseline).digest(),))
    db.execute("INSERT INTO nodes VALUES('n1')")
    db.executemany("INSERT INTO lights(node_id,mode) VALUES('n1',?)", [("off",), ("manual",)])
    db.commit()
    db.close()


class AddObjects(unittest.TestCase):
    def test_a_changed_table_is_rebuilt_with_every_row_and_its_index(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, 'hub.sqlite')
            live(path, OLD)
            steps, rows, _ = addobjects.upgrade(path, NEW, dry_run=True)
            self.assertIn('created table cameras', steps)
            db = sqlite3.connect(path)
            self.assertNotIn('source', [c[1] for c in db.execute('PRAGMA table_info(lights)')], 'dry run wrote')
            db.close()
            steps, rows, _ = addobjects.upgrade(path, NEW)
            self.assertEqual(rows, 3)
            db = sqlite3.connect(path)
            self.assertEqual(db.execute("SELECT mode, source FROM lights ORDER BY mode").fetchall(), [('manual', 'manual'), ('off', 'manual')])
            db.execute("INSERT INTO lights(node_id,mode) VALUES('n1','adaptive')")
            self.assertEqual(db.execute("SELECT count(*) FROM sqlite_master WHERE name='idx_lights'").fetchone()[0], 1)
            self.assertEqual(db.execute("SELECT checksum FROM _sqlx_migrations").fetchone()[0], hashlib.sha384(NEW).digest())
            db.close()
            # A second run finds nothing to do: the quoted name a rebuild
            # leaves behind is not a change.
            steps, rows, _ = addobjects.upgrade(path, NEW)
            self.assertFalse([x for x in steps if x.startswith('rebuilt')], steps)

    def test_a_column_that_would_be_lost_is_refused_and_nothing_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, 'hub.sqlite')
            live(path, NEW)
            fewer = NEW.replace(b", source TEXT NOT NULL DEFAULT 'manual'", b"")
            with self.assertRaises(AssertionError):
                addobjects.upgrade(path, fewer)
            db = sqlite3.connect(path)
            self.assertEqual(db.execute("SELECT checksum FROM _sqlx_migrations").fetchone()[0], hashlib.sha384(NEW).digest())
            self.assertEqual(db.execute("SELECT count(*) FROM lights").fetchone()[0], 2)
            db.close()


if __name__ == '__main__':
    unittest.main()
