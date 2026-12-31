# Bench Wiring v2 integration

The Hub works from its last synchronized copy while the library is offline. The bridge reads assigned revisions and catalog data. Node bindings name a physical bench, controller instance and Component instances. Check the mapping on every bench change. A drawing represents intended connections. Physical continuity requires separate verified evidence.

## Staging the prototype

Run `python scripts/wiring/map-library.py MANIFEST NEW_DIRECTORY --hub SNAPSHOT` on the one-bench export. Use an offline SQLite snapshot of the pre-library Hub and sqlx-cli. The tool creates a fresh database from 0001 in the new directory, copies data with destination triggers suspended, restores the triggers and compares all rows. Keep history-links.json with the manifest. Resolve any missing exact revision before switching. Review nodes.json and catalog.json in that directory. Check each walkthrough ID against the imported document and each Node against its recorded revision. Use RHIZO_WIRING_LINKS and RHIZO_HARDWARE_CATALOG for an isolated bridge. Deploy both reviewed mappings together at cutover. Update the setup fixture to the mapped walkthrough when replacing the catalog.

The prototype keeps the cursor table in 0001_initial.sql. An existing SQLx database has a different migration checksum. Keep a complete backup before creating a fresh target. Rehearse restoring historical data, acknowledgement state, observer exports and notifications before replacing any database whose history is required. Never edit migration metadata to suppress a checksum failure.

## Synchronization and recovery

Use a separate test Hub and library. Read the upstream cursor by installation ID from the hardware bench-history API. The bridge sends summaries and acknowledges each page through bench-cursor. Deduplicate by installation, event ID, fact and component. A retry of a partial page must leave notification counts unchanged. Stop if the Hub cursor is ahead of the restored library. Restore matched backups of both systems.

Start a new run to repeat a procedure. Use its ID and stable item IDs with the wait and cutoff tools. Generated procedures go to an explicit --out directory for validation and import. Never write JSON into a running service. Keep instrument frames, private notes and photos local.
