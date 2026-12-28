#!/usr/bin/env python3
"""Bring a live Hub database in line with a changed 0001 baseline (prototype).

    python scripts/database/addobjects.py DATABASE NEW_BASELINE [--dry-run]

The Hub must be stopped. In one transaction, committed only if every check
passes:

- creates the tables, indexes, triggers and views the baseline adds, and
  replaces each existing index, trigger or view whose definition changed;
- rebuilds each existing table whose definition changed (a new column, a new
  CHECK): the new table is created under a temporary name, every row is copied
  by column name, the old one dropped and the new one renamed, then its indexes
  and triggers are created again. A column that the baseline no longer has is
  refused, so no data is dropped; a new NOT NULL column needs a default;
- sets the migration checksum to the new baseline, so the Hub accepts it.

Checks: integrity before and after, one applied migration, the same objects as
a fresh baseline with the same columns, unchanged row counts, no foreign-key
violations. Rollback is the backup taken before (scripts/database/hub-backup.py).
Prints object names and counts only, never data.
"""
import hashlib
import sqlite3
import sys

OBJECTS = ("SELECT name,type,tbl_name,sql FROM sqlite_master "
           "WHERE sql IS NOT NULL AND name!='_sqlx_migrations' AND name NOT LIKE 'sqlite_%' ORDER BY name")
ORDER = {"table": 0, "index": 1, "trigger": 2, "view": 3}


def same_sql(name, have, wanted):
    """Whether two CREATE statements are equal, ignoring the quotes SQLite
    puts around a table's name after `ALTER TABLE ... RENAME`."""
    quoted = f'CREATE TABLE "{name}"'
    if have.startswith(quoted):
        have = f"CREATE TABLE {name}" + have[len(quoted):]
    return have == wanted


def columns(db, table):
    return [c[1] for c in db.execute(f'PRAGMA table_xinfo("{table}")')]


def upgrade(path, baseline, dry_run=False):
    fresh = sqlite3.connect(":memory:")
    fresh.executescript(baseline.decode())
    wanted = {r[0]: r for r in fresh.execute(OBJECTS)}

    db = sqlite3.connect(path, isolation_level=None, timeout=10)
    assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",), "integrity check failed"
    assert db.execute("SELECT version,success FROM _sqlx_migrations").fetchall() == [(1, 1)], \
        "expected exactly one applied baseline"
    tables = [t for (t,) in db.execute(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name!='_sqlx_migrations'")]
    counts = lambda: {t: db.execute(f'SELECT count(*) FROM "{t}"').fetchone()[0] for t in tables}
    done = []

    db.execute("PRAGMA foreign_keys=OFF")
    db.execute("PRAGMA legacy_alter_table=ON")
    db.execute("BEGIN IMMEDIATE")
    try:
        before = counts()
        have = {r[0]: r for r in db.execute(OBJECTS)}
        extra = sorted(n for n in set(have) - set(wanted) if have[n][1] == "table")
        assert not extra, f"tables the baseline no longer has: {extra}"
        # Tables whose definition changed: rebuild, keeping every row.
        for name in sorted(n for n in have if n in wanted and have[n][1] == "table"
                           and not same_sql(n, have[n][3], wanted[n][3])):
            old, new = columns(db, name), columns(fresh, name)
            lost = [c for c in old if c not in new]
            assert not lost, f"{name}: columns would be lost: {lost}"
            temp = f"_new_{name}"
            db.execute(wanted[name][3].replace(f"CREATE TABLE {name}", f'CREATE TABLE "{temp}"', 1))
            common = ",".join(f'"{c}"' for c in old)
            db.execute(f'INSERT INTO "{temp}"({common}) SELECT {common} FROM "{name}"')
            db.execute(f'DROP TABLE "{name}"')
            db.execute(f'ALTER TABLE "{temp}" RENAME TO "{name}"')
            done.append(f"rebuilt table {name} (+{len(new) - len(old)} columns)")
        have = {r[0]: r for r in db.execute(OBJECTS)}
        # Indexes, triggers and views hold no rows: a changed one is replaced.
        for n in sorted(n for n in have if n in wanted and have[n][1] in ("index", "trigger", "view")
                        and have[n][1] == wanted[n][1] and have[n][3] != wanted[n][3]):
            db.execute(f'DROP {have[n][1].upper()} "{n}"')
            done.append(f"replaced {have[n][1]} {n}")
        have = {r[0]: r for r in db.execute(OBJECTS)}
        for n in sorted(set(wanted) - set(have), key=lambda n: ORDER[wanted[n][1]]):
            db.execute(wanted[n][3])
            done.append(f"created {wanted[n][1]} {n}")
        have = {r[0]: r for r in db.execute(OBJECTS)}
        assert set(have) == set(wanted), f"objects differ: {sorted(set(have) ^ set(wanted))}"
        for n, row in have.items():
            if row[1] == "table":
                assert columns(db, n) == columns(fresh, n), f"{n}: columns differ"
            else:
                assert row[3] == wanted[n][3], f"{n}: definition differs"
        db.execute("UPDATE _sqlx_migrations SET checksum=? WHERE version=1", (hashlib.sha384(baseline).digest(),))
        after = {t: n for t, n in counts().items() if t in before}
        assert after == before, "row counts changed"
        assert db.execute("PRAGMA foreign_key_check").fetchall() == [], "foreign keys broken"
        if dry_run:
            db.execute("ROLLBACK")
        else:
            db.execute("COMMIT")
    except BaseException:
        if db.in_transaction:
            db.execute("ROLLBACK")
        db.close()
        raise
    db.execute("PRAGMA foreign_keys=ON")
    assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",), "integrity check failed after"
    if not dry_run:
        db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    db.close()
    return done, sum(before.values()), len(before)


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if a != "--dry-run"]
    if len(args) != 2:
        raise SystemExit(__doc__)
    steps, rows, n = upgrade(args[0], open(args[1], "rb").read(), "--dry-run" in sys.argv)
    for s in steps:
        print(s)
    print(f"{'dry run, nothing written' if '--dry-run' in sys.argv else 'checksum set'} | "
          f"rows unchanged in {n} tables: {rows}")
