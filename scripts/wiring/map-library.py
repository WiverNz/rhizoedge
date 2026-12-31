#!/usr/bin/env python3
"""Stage bindings for a single physical bench outside the source tree."""
import argparse
import json
from pathlib import Path


def restore_hub(snapshot, output, manifest):
    """Populate only a new database initialized by SQLx, including its own migration ledger."""
    import sqlite3
    import subprocess
    from itertools import zip_longest

    source = snapshot.resolve(strict=True).as_uri() + "?mode=ro"
    target = output / "hub.sqlite"
    target.touch(exist_ok=False)
    schema = Path(__file__).resolve().parents[2] / "migrations/hub"
    subprocess.run(["sqlx", "migrate", "run", "--source", str(schema),
                    "--database-url", "sqlite://hub.sqlite"], cwd=output, check=True)
    db = sqlite3.connect(target, uri=True)
    try:
        db.execute("ATTACH DATABASE ? AS prior", (source,))
        tables = "SELECT name FROM {}.sqlite_master WHERE type='table' AND name!='_sqlx_migrations'"
        old = {r[0] for r in db.execute(tables.format("prior"))}
        new = {r[0] for r in db.execute(tables.format("main"))}
        if new != old | {"bench_cursors"} or "bench_cursors" in old:
            raise ValueError("Unexpected Hub schema")
        db.execute("PRAGMA foreign_keys=OFF")
        db.execute("BEGIN")
        # Inserting old events must not enqueue new deliveries or repeat actions.
        triggers = db.execute("SELECT name,sql FROM main.sqlite_master WHERE type='trigger'").fetchall()
        for name, _ in triggers:
            db.execute(f'DROP TRIGGER main."{name}"')
        for name in sorted(old, key=lambda x: x == "sqlite_sequence"):
            def columns(schema_name):
                return [r[1] for r in db.execute(f'PRAGMA {schema_name}.table_info("{name}")')]
            names = columns("main")
            if set(names) != set(columns("prior")):
                raise ValueError(f"Column mismatch in {name}")
            fields = ",".join(f'"{c}"' for c in names)
            db.execute(f'DELETE FROM main."{name}"')
            db.execute(f'INSERT INTO main."{name}" ({fields}) SELECT {fields} FROM prior."{name}"')
            keys = sorted((r[5], r[1]) for r in db.execute(f'PRAGMA main.table_info("{name}")') if r[5])
            order = ",".join(f'"{key}"' for _, key in keys) or "rowid"
            def rows(schema_name):
                return db.execute(f'SELECT {fields} FROM {schema_name}."{name}" ORDER BY {order}')
            if any(a != b for a, b in zip_longest(rows("main"), rows("prior"))):
                raise ValueError(f"Restore mismatch in {name}")
        for _, sql in triggers:
            db.execute(sql)
        if db.execute("PRAGMA main.foreign_key_check").fetchone():
            raise ValueError("Foreign key mismatch")
        if db.execute("PRAGMA main.integrity_check").fetchall() != [("ok",)]:
            raise ValueError("Integrity check failed")
        refs = {}
        for event, raw in db.execute("SELECT id,data FROM observer_events WHERE source='bench'"):
            data = json.loads(raw)
            key = data.get("walkthrough", "")
            ref = key + ":" + str(data.get("revision"))
            refs[event] = {"document": manifest["documents"].get(key),
                           "revision": manifest["revisions"].get(ref)}
        db.commit()
        print("Verified tables", len(old), "bench events", len(refs),
              "without exact revision", sum(not x["revision"] for x in refs.values()))
        with (output / "history-links.json").open("x", encoding="utf-8") as file:
            json.dump(refs, file, indent=2)
    finally:
        db.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("output", type=Path, help="new directory for review")
    parser.add_argument("--hub", type=Path, help="consistent offline SQLite snapshot")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2] / "docs"
    manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    links = json.loads((root / "wiring/links/nodes.json").read_text(encoding="utf-8"))
    for link in links.values():
        if link.pop("diagram") != "current-bench-state":
            raise ValueError("Review bench ownership for every Node")
        link["bench"] = manifest["bench"]
    catalog = (root / "hardware/catalog.json").read_text(encoding="utf-8")

    def rewrite(item):
        if isinstance(item, dict) and "walkthrough" in item:
            item["walkthrough"] = manifest["documents"][item["walkthrough"]]
        return item

    mapped = json.loads(catalog, object_hook=rewrite)
    args.output.mkdir()
    if args.hub:
        restore_hub(args.hub, args.output, manifest)
    for name, value in [("nodes", links), ("catalog", mapped)]:
        with (args.output / (name + ".json")).open("x", encoding="utf-8") as file:
            json.dump(value, file, ensure_ascii=False, indent=2)
            file.write("\n")


if __name__ == "__main__":
    main()
