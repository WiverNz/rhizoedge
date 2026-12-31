# Bench Wiring v2 integration

The Hub works from its last synchronized copy while the library is offline. The bridge reads assigned revisions and catalog data. Node bindings name a physical bench, controller instance and Component instances. Check the mapping on every bench change. A drawing represents intended connections. Physical continuity requires separate verified evidence.

## Staging the prototype

Run `python scripts/wiring/map-library.py MANIFEST NEW_DIRECTORY --hub SNAPSHOT` on the one-bench export. Use an offline SQLite snapshot of the pre-library Hub and sqlx-cli. The tool creates a fresh database from 0001 in the new directory, copies data with destination triggers suspended, restores the triggers and compares all rows. Keep history-links.json with the manifest. Resolve any missing exact revision before switching. Review nodes.json and catalog.json in that directory. Check each walkthrough ID against the imported document and each Node against its recorded revision. Use RHIZO_WIRING_LINKS and RHIZO_HARDWARE_CATALOG for an isolated bridge. Deploy both reviewed mappings together at cutover. Update the setup fixture to the mapped walkthrough when replacing the catalog.

The prototype keeps the cursor table in 0001_initial.sql. An existing SQLx database has a different migration checksum. Keep a complete backup before creating a fresh target. Rehearse restoring historical data, acknowledgement state, observer exports and notifications before replacing any database whose history is required. Never edit migration metadata to suppress a checksum failure.

## Tracked copies

`docs/wiring/*.json` holds a tracked copy of each library document in use: the bench state and the procedures. The copy uses one fixed format (UTF-8, two-space indentation, LF), so Git shows only real changes and the copies can be passed on for review without the library.

`docs/wiring/links/documents.json` records which copy is which document. Each path under `docs/wiring` maps to the document ID, its bench ID, its short name for reference and the revision the copy last matched. The installation ID of the Bench Wiring library is recorded once. File names and short names identify nothing: a copy that is not in the index, a second file with the same name or a copy taken to another library is refused, and one document cannot be tracked by two paths. Commit the index together with the copies.

```sh
python scripts/wiring/sync-document.py check                     # whole index; 0 equal, 4 different
python scripts/wiring/sync-document.py pull docs/wiring/m11-pump-first-dose.json
python scripts/wiring/sync-document.py push docs/wiring/m11-pump-first-dose.json
python scripts/wiring/sync-document.py push --watch docs/wiring/m11-pump-first-dose.json
python scripts/wiring/sync-document.py push --create --slug new-procedure --status published docs/wiring/new-procedure.json
python scripts/wiring/sync-document.py pull --document ID docs/wiring/existing.json
```

`push` runs the library diagnostics and saves a new revision only when the content changed. It needs the revision in the index to be the head of the document. If the document was saved in Bench Wiring since, or the index in this checkout is older than another one's push, it stops with exit code 3 and overwrites nothing; compare, then `pull` or merge by hand. `pull` refuses to drop local edits that are not in the library unless `--overwrite` is given. `--watch` sends a save after two quiet seconds and keeps watching after an error. `--create` adds an untracked copy as a new document of `--bench` (default `3k5v`) or, with `--unbound`, of no bench. `pull --document ID` starts tracking an existing document. To rename a copy, rename the file and its key in the index in one commit. `check` without files also lists JSON files in `docs/wiring` that the index does not track.

None of the commands assigns the recorded state of a bench: that stays the approved `PUT /api/benches/{id}/current`. The copy of the state is the head of its document, which can be newer than the assigned revision. `BENCH_WIRING_URL` selects another library and `WIRING_COPIES` another copy folder with its own index, for example for an isolated test instance.

## Synchronization and recovery

Use a separate test Hub and library. Read the upstream cursor by installation ID from the hardware bench-history API. The bridge sends summaries and acknowledges each page through bench-cursor. Deduplicate by installation, event ID, fact and component. A retry of a partial page must leave notification counts unchanged. Stop if the Hub cursor is ahead of the restored library. Restore matched backups of both systems.

Start a new run to repeat a procedure. Use its ID and stable item IDs with the wait and cutoff tools. Generated procedures go to an explicit --out directory for validation and import. Never write JSON into a running service. Keep instrument frames, private notes and photos local.
