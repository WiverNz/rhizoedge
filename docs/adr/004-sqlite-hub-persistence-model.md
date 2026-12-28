# ADR-004 - SQLite Hub persistence model

## Status

Accepted - 2026-08-25. Implemented in M3.

**Revised 2026-08-26.** The `measurements` table changed from wide typed columns
to a **narrow typed-kind** table ([ADR-017](017-extensible-measurement-model.md));
`plants.node_id` was **removed** and `plants.profile_id` made nullable, because
a plant now reaches hardware through bindings and a profile is only a template;
and tables were added for plant bindings, per-measurement policies, offline
policies, Node capabilities, and reported history gaps
([ADR-016](016-plant-binding-and-policy-model.md),
[ADR-015](015-node-offline-autonomy.md)). Everything this ADR says about WAL,
the single writer, timestamp representation, and the deduplicate-and-persist
transaction is unchanged.

**Amended 2026-10-22 by [ADR-021](021-independent-plant-lockouts.md).** Plant
lockouts live in `plant_lockouts`, one row per `(plant_id, reason)`, now part
of the baseline below. `plants.lockout_reason`
and `plants.lockout_since` remain in the schema as a **display summary** that no
decision reads; the table is authoritative.

**Amended 2026-12-27 (modularity audit, MOD-14).** Two descriptions here no
longer matched the implementation and are corrected below, decided by the owner:
writes are made by several coordinated writers, not by the pipeline alone (see
"Writers"), and the prototype schema rule and where it ends are stated under
"Migrations". No behaviour changed with this amendment.

## Context

The Hub must survive crashes without re-watering (SAFETY-010), must deduplicate
QoS 1 redeliveries across restarts (SAFETY-001), and must compute a rolling
24-hour water total that cannot be reset by a restart (SAFETY-006). All three
require durable state with real transactions.

The deployment target is a Raspberry Pi with an SD card, one writer process, and
tens of writes per minute.

## Decision

### SQLite via `sqlx`, WAL mode

- **SQLite**, not Postgres-at-the-Hub: no separate process to supervise, no
  network, atomic file backup, and it comfortably handles three orders of
  magnitude more write volume than this workload.
- **`sqlx`**, not `rusqlite` or `diesel`: async-native so it composes with Tokio
  without `spawn_blocking` wrappers, and compile-time-checked queries via
  `sqlx::query!` catch schema/code drift at build time. `sqlx migrate` gives
  embedded migrations with no runtime file dependency.
- **WAL mode**, `synchronous = NORMAL`, `busy_timeout = 5000`, `foreign_keys = ON`.
  WAL allows the API's reads to proceed during the pipeline's writes.
  `NORMAL` rather than `FULL` because WAL + NORMAL survives process crashes
  (the case we care about) and only risks the last transactions on OS/power
  loss - an acceptable trade for a 10× reduction in SD card wear.

### Writers

*As decided on 2026-08-25:* all writes go through the pipeline task, other tasks
read, enforced by the repository API shape.

*As amended on 2026-12-27:* the Hub has several writers in one process, sharing
one WAL database: the ingest pipeline, the REST handlers (plans, settings,
calibrations, owner data), the control path (commands, configuration), the
observer and notification workers, and firmware registration. This is the
retained design, not a deviation to undo: SQLite serialises the writes, the
pool's busy timeout absorbs short contention, and each change that must be
atomic is one transaction. What stays required, whoever writes:

- the ingest persist-and-dedup transaction below;
- a command is persisted before it is published (`control/command.rs`);
- a Node configuration version is committed with its exact payload before it is
  published, under one lock per Node; a version names one payload, a failed publish
  stays pending and goes out at the next broker connection or the bounded retry, except a
  pump permission, which is taken back and is never restored or retried before the Node
  reports that very version; a version the Node applied and then lost is put back as a new
  try (`pending` again, so a refusal, a retry or a failed hand-over shows) while
  `ever_applied` keeps that it held it; a withdrawn hardware change is replaced by a newer version and
  its versions are marked superseded in the same transaction. Every state change of a
  version has one owner and starts only from the states `lifecycle::Transition` lists: the
  Hub's are made only by `control/versions.rs`, the Node's reports by the triggers on
  `nodes`; a hardware plan's sent state, history and service marks are written with the
  version by `hardware/store.rs` (`control/config.rs`, `control/lifecycle.rs`,
  `control/versions.rs`, `node_config_versions`, MOD-11);
- an outbox entry commits in the transaction of the change it reports;
- a change made of several writes is one transaction (example: accepting a scale
  calibration, its tare and its observer fact, `scale::accept_calibration`);
- no transaction is held open across an MQTT publish or any external delivery.

New write paths follow the same list. Read models may query directly where the
query and the response belong together.

### Timestamps as INTEGER milliseconds

Every time column is `INTEGER NOT NULL` holding Unix epoch milliseconds UTC.
Rationale in [time-model.md](../architecture/time-model.md) §2: efficient
indexing, unambiguous comparison, no timezone ambiguity, sub-second resolution
for pump durations.

### Schema

```sql
-- Identity and lifecycle -----------------------------------------------------
CREATE TABLE nodes (
    node_id              TEXT PRIMARY KEY,
    name                   TEXT,
    firmware_version       TEXT,
    boot_id                TEXT,
    last_sequence          INTEGER,
    status                 TEXT NOT NULL DEFAULT 'unknown',  -- online|offline|unknown
    clock_synced           INTEGER NOT NULL DEFAULT 0,
    last_seen_at           INTEGER,
    desired_config_version INTEGER NOT NULL DEFAULT 0,
    applied_config_version INTEGER,
    status_boot_generation INTEGER, -- persisted node counter; status order
    status_sequence        INTEGER, -- normal-status high-water in generation
    status_lwt_message_id  TEXT,    -- one fixed LWT identity for current boot
    created_at             INTEGER NOT NULL
);

CREATE TABLE plant_profiles (
    profile_id   TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    profile_json TEXT NOT NULL,       -- validated on write (configuration-model L4)
    updated_at   INTEGER NOT NULL
);

-- No node_id: a plant reaches its hardware through sensor_bindings and an
-- optional actuator_binding (ADR-016), so nodes and plants are many-to-many.
CREATE TABLE plants (
    plant_id              TEXT PRIMARY KEY,
    profile_id            TEXT REFERENCES plant_profiles(profile_id),  -- template only, nullable
    name                  TEXT NOT NULL,
    species               TEXT,
    pot_volume_ml         REAL,
    soil_type             TEXT,
    auto_watering_enabled INTEGER NOT NULL DEFAULT 0,   -- opt-in, SAFETY-012
    lockout_reason        TEXT,      -- display summary only (ADR-021)
    lockout_since         INTEGER,   -- display summary only (ADR-021)
    created_at            INTEGER NOT NULL
);

-- Ingestion ------------------------------------------------------------------
CREATE TABLE processed_messages (
    message_id  TEXT PRIMARY KEY,
    node_id   TEXT NOT NULL,
    kind        TEXT NOT NULL,
    received_at INTEGER NOT NULL
);
CREATE INDEX idx_processed_received ON processed_messages(received_at);

-- Narrow typed-kind table (ADR-017). One row per sample, not per message.
CREATE TABLE measurements (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id       TEXT NOT NULL REFERENCES nodes(node_id),
    sensor_id       TEXT,
    point           TEXT NOT NULL DEFAULT 'default',
    kind            TEXT NOT NULL,          -- MeasurementKind, snake_case
    value_num       REAL,                   -- Scalar kinds
    value_bool      INTEGER,                -- Boolean kinds (leak_state)
    unit            TEXT NOT NULL,          -- canonical unit for the kind
    quality         TEXT NOT NULL,          -- ok|uncalibrated|suspect|fault
    calibration_ref TEXT,
    received_at     INTEGER NOT NULL,       -- hub clock: AUTHORITATIVE
    node_time_ms  INTEGER,                -- node clock: advisory only
    boot_id         TEXT,
    sequence        INTEGER,
    batch_id        TEXT NOT NULL,          -- groups one sampling cycle
    origin          TEXT NOT NULL DEFAULT 'live',  -- live|offline_replay
    source_message_id TEXT,                -- stable transport effect identity
    sample_index    INTEGER                -- position within telemetry.batch
);
-- The safety-critical lookup: latest control sample for a plant binding.
CREATE INDEX idx_meas_lookup ON measurements(node_id, point, kind, received_at DESC);
CREATE INDEX idx_meas_time   ON measurements(received_at);
CREATE INDEX idx_meas_batch  ON measurements(batch_id);
CREATE UNIQUE INDEX uq_measurement_batch_sample
    ON measurements(node_id, batch_id, sample_index)
    WHERE sample_index IS NOT NULL;

CREATE TABLE node_events (
    event_id    TEXT PRIMARY KEY,
    node_id   TEXT NOT NULL,
    kind        TEXT NOT NULL,       -- offline|boot|leak|sensor_invalid|…
    severity    TEXT NOT NULL,       -- info|warning|critical
    detail_json TEXT,
    occurred_at INTEGER NOT NULL
);
CREATE INDEX idx_node_events_node_time ON node_events(node_id, occurred_at DESC);

-- Reported gaps in node-buffered history (SAFETY-020). A gap is data.
CREATE TABLE history_gaps (
    gap_id      TEXT PRIMARY KEY,
    node_id   TEXT NOT NULL,
    boot_id     TEXT NOT NULL,
    from_seq    INTEGER NOT NULL,
    to_seq      INTEGER NOT NULL,
    lost_count  INTEGER NOT NULL,
    tier        TEXT NOT NULL,             -- audit|telemetry
    reported_at INTEGER NOT NULL
);

CREATE TABLE quarantined_messages (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    topic       TEXT NOT NULL,
    payload     BLOB,                -- truncated to 1 KiB
    error       TEXT NOT NULL,
    received_at INTEGER NOT NULL
);

-- Control --------------------------------------------------------------------
CREATE TABLE commands (
    command_id   TEXT PRIMARY KEY,        -- UUIDv7, idempotency key
    node_id    TEXT NOT NULL,
    plant_id     TEXT REFERENCES plants(plant_id),
    kind         TEXT NOT NULL,           -- water|tare|calibrate
    requested_ml REAL,
    mode         TEXT NOT NULL,           -- manual|recommended|automatic
    issued_at    INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL,
    status       TEXT NOT NULL,           -- issued|in_flight|completed|rejected
                                          -- |expired|failed|interrupted
    published_at INTEGER,
    settled_at   INTEGER,
    reason       TEXT
);
CREATE INDEX idx_commands_open ON commands(status, expires_at);

CREATE TABLE watering_events (
    watering_event_id TEXT PRIMARY KEY,
    plant_id          TEXT NOT NULL REFERENCES plants(plant_id),
    command_id        TEXT UNIQUE REFERENCES commands(command_id),  -- NULL = detected
    mode              TEXT NOT NULL,     -- manual|recommended|automatic|detected
    started_at        INTEGER NOT NULL,
    completed_at      INTEGER,
    requested_ml      REAL,
    delivered_ml      REAL,
    status            TEXT NOT NULL,
    reason_json       TEXT
);
CREATE INDEX idx_watering_plant_time ON watering_events(plant_id, completed_at DESC);

-- Capability, binding, and policy model (ADR-016) ----------------------------
CREATE TABLE node_capabilities (
    node_id     TEXT NOT NULL REFERENCES nodes(node_id),
    capability_id TEXT NOT NULL,          -- sensor_id or actuator_id
    class         TEXT NOT NULL,          -- sensor|actuator
    kinds_json    TEXT NOT NULL,          -- measurement kinds, or actuator kind
    point         TEXT,
    limits_json   TEXT,
    declared_at   INTEGER NOT NULL,
    PRIMARY KEY (node_id, capability_id)
);

CREATE TABLE sensor_bindings (
    binding_id TEXT PRIMARY KEY,
    plant_id   TEXT NOT NULL REFERENCES plants(plant_id) ON DELETE CASCADE,
    node_id  TEXT NOT NULL,
    sensor_id  TEXT NOT NULL,
    point      TEXT NOT NULL DEFAULT 'default',
    kind       TEXT NOT NULL,
    role       TEXT NOT NULL,             -- control|required|advisory
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_binding_plant ON sensor_bindings(plant_id, role);
CREATE UNIQUE INDEX uq_binding_control ON sensor_bindings(plant_id)
    WHERE role = 'control';                -- at most one control binding

CREATE TABLE actuator_bindings (           -- 0..1 per plant; absence is normal
    plant_id    TEXT PRIMARY KEY REFERENCES plants(plant_id) ON DELETE CASCADE,
    node_id   TEXT NOT NULL,
    actuator_id TEXT NOT NULL,
    kind        TEXT NOT NULL,             -- irrigation_pump today
    created_at  INTEGER NOT NULL
);

CREATE TABLE measurement_policies (
    plant_id            TEXT NOT NULL REFERENCES plants(plant_id) ON DELETE CASCADE,
    kind                TEXT NOT NULL,
    target_min          REAL, target_max    REAL,
    warning_low         REAL, warning_high  REAL,
    critical_low        REAL, critical_high REAL,
    stale_after_ms      INTEGER NOT NULL,
    hysteresis          REAL,
    confirm_duration_ms INTEGER,
    updated_at          INTEGER NOT NULL,
    PRIMARY KEY (plant_id, kind)
);

-- Offline policy: hub-authored desired state, node-applied (ADR-015)
CREATE TABLE offline_policies (
    plant_id        TEXT PRIMARY KEY REFERENCES plants(plant_id) ON DELETE CASCADE,
    policy_version  INTEGER NOT NULL,
    enabled         INTEGER NOT NULL DEFAULT 0,   -- opt-in, SAFETY-012
    policy_json     TEXT NOT NULL,                -- validated before write
    published_at    INTEGER,
    applied_version INTEGER,                      -- echoed by the node
    applied_at      INTEGER,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE irrigation_state (
    plant_id               TEXT PRIMARY KEY REFERENCES plants(plant_id),
    state                  TEXT NOT NULL,
    state_since            INTEGER NOT NULL,
    doses_this_cycle       INTEGER NOT NULL DEFAULT 0,
    cycle_started_at       INTEGER,
    last_cycle_completed_at INTEGER,
    wait_until             INTEGER,
    active_command_id      TEXT REFERENCES commands(command_id),
    updated_at             INTEGER NOT NULL,
    -- The readings recovery and no-delivery detection compare against, taken at
    -- the *start* of a cycle rather than before each dose, so two unresponsive
    -- doses look like two.
    pre_dose_vwc           REAL,
    pre_dose_grams         REAL
);

-- Command intents (M6 / ADR-018 §3) ------------------------------------------
--
-- A dose an operator asked for while a battery node was asleep. **An intent is
-- not a command**, and the nullable `command_id` is where that is visible: no
-- command exists until the wake mints one, so there is still exactly one
-- persist-before-publish moment per command and a delivery retry still reuses
-- the id allocated at that moment. `commands` gained no column.
--
-- Two expiries, deliberately separate. `intent_expires_at` is the hub's clock
-- and never reaches a node; the wire TTL is unchanged at 120 s and is what the
-- node validates (SAFETY-002).
CREATE TABLE command_intents (
    intent_id               TEXT PRIMARY KEY,      -- UUIDv7
    plant_id                TEXT NOT NULL REFERENCES plants(plant_id),
    node_id               TEXT NOT NULL,
    kind                    TEXT NOT NULL,         -- 'water' only, in v1
    requested_ml            REAL NOT NULL,
    mode                    TEXT NOT NULL,
    created_at              INTEGER NOT NULL,
    intent_expires_at       INTEGER NOT NULL,
    expected_delivery_after INTEGER,
    state                   TEXT NOT NULL,         -- pending_for_node_wake |
                                                   -- sent | refused |
                                                   -- expired_before_wake
    command_id              TEXT REFERENCES commands(command_id),  -- NULL until
                                                                  -- delivery
    refusal_reason          TEXT,
    settled_at              INTEGER,
    updated_at              INTEGER NOT NULL
);
-- At most one open water intent per plant. The rolling cap would bound the total
-- anyway, but arriving at the cap by accident is not a design.
CREATE UNIQUE INDEX uq_open_water_intent
    ON command_intents(plant_id)
    WHERE state = 'pending_for_node_wake' AND kind = 'water';
CREATE INDEX idx_intents_open ON command_intents(state, intent_expires_at);

-- Cloud outbox ---------------------------------------------------------------
CREATE TABLE pending_cloud_events (
    event_id        TEXT PRIMARY KEY,     -- UUIDv7, cloud idempotency key
    kind            TEXT NOT NULL,
    value_tier      TEXT NOT NULL,        -- 'high' | 'low'  (pruning policy)
    payload_json    TEXT NOT NULL,
    status          TEXT NOT NULL,        -- pending|synced|quarantined
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    last_error      TEXT,
    created_at      INTEGER NOT NULL,
    synced_at       INTEGER
);
CREATE INDEX idx_outbox_ready ON pending_cloud_events(status, next_attempt_at);
```

### The persist-and-dedup transaction

The mechanism behind SAFETY-001 and SAFETY-010:

```rust
let mut tx = pool.begin().await?;

let inserted = sqlx::query!(
    "INSERT INTO processed_messages (message_id, node_id, kind, received_at)
     VALUES (?, ?, ?, ?) ON CONFLICT(message_id) DO NOTHING",
    message_id, node_id, kind, received_at
).execute(&mut *tx).await?.rows_affected();

if inserted == 0 {
    tx.rollback().await?;          // duplicate: no effects, ever
    metrics::duplicate_messages(kind);
    return Ok(Outcome::Duplicate);
}

// … measurement insert, node update, outbox insert …

tx.commit().await?;                // all or nothing
```

The dedup marker and the effects share a transaction. There is no window in
which one is durable without the other.

`processed_messages` is a bounded transport fast path, not the lifetime
identity of an effect. Markers older than seven days may be deleted only because
each effect also has stable uniqueness or ordering. Status is the mutable case:
the single `nodes` row retains its greatest persisted `boot_generation`, the
greatest normal status `sequence` within it, and the fixed LWT identity for that
boot. Replaying an older logical status after marker deletion is therefore a
no-op and cannot refresh `last_seen_at`; storage remains one row per Node.

### Why a narrow measurement table rather than wide columns

The wide table cost a migration per sensor kind and could not express `quality`,
`unit`, or `calibration_ref` per reading. The narrow table costs **six rows per
sampling cycle instead of one** - roughly 1 700 rows/Node/day at a 300 s
interval, about 630 k/Node/year, tens of megabytes with indexes. SQLite is
entirely comfortable there, and M13 downsampling bounds it further.

`batch_id` preserves the one thing a wide row gave for free: which readings came
from the same instant. Charts and the manual-watering detector both need it.

`origin` distinguishes live telemetry from replayed offline history, so a
reconciled autonomous dose stays visibly attributable
([ADR-015](015-node-offline-autonomy.md) §8).

The safety-critical query stays a single index seek on `idx_meas_lookup`, which
was the property that had to survive the change.

### `commands.command_id` is a natural primary key

Not a surrogate `INTEGER` id with a unique index. Making the idempotency key the
primary key means a duplicate insert fails at the storage layer rather than
relying on application logic to check first - the guarantee holds even if
someone writes the check-then-insert race.

### Retention

Transport markers older than 7 days are pruned only when the durable effect has
its own stable uniqueness: telemetry uses `(node_id, batch_id, sample_index)`,
actuator state retains `message_id`, command results use `command_id`, and replay
uses `event_id`. `node.status` is a mutable projection with no separate effect row,
and retained status or a fixed LWT can be redelivered indefinitely, so its
transport marker is retained. `pending_cloud_events` with `status='synced'`
older than 24 hours and `quarantined_messages` beyond 1000 rows are pruned by a
periodic task. Since 2026-12-20 `measurements` are summarized per 1 and 15 minutes and
pruned after 30 days by default. Progress is the raw row id, stored with the summaries,
so each row counts once whatever the clock does. See
[deployment-model.md](../architecture/deployment-model.md) §4 for tiers and settings.

`watering_events`, `commands`, and `node_events` are **never auto-pruned** -
they are the record of what the machine did to a living thing.

The seven-day transport horizon is not itself the correctness boundary. Late
duplicates are stopped by stable effect uniqueness, while the status exception
preserves its marker. This covers application replay and retained/LWT delivery,
not merely normal QoS session timing.

### Migrations

`sqlx::migrate!()` embedded from `migrations/hub/`. Forward-only, numbered,
never edited after being applied anywhere. Migrations run automatically at
startup before any other subsystem - a controller that cannot migrate must not
serve traffic or make decisions.

**`0001_initial.sql`** is the canonical pre-release baseline, holding the whole
schema through M6. While no release exists it may keep absorbing
development-only schema changes (`versioning-policy.md` §4); after the first
deployment it and every later migration are immutable.

On 2026-12-20 the two later files, `0002_plant_lockouts.sql` and
`0003_plant_moisture_reference.sql`, were folded back into it under
[versioning-policy.md](../protocol/versioning-policy.md) §4: the prototype has no
release or deployment to upgrade. The backfill from `plants.lockout_reason` went with
them.

Also on 2026-12-20 the tables `annotations` and `annotation_revisions` and three
indexes went straight into the baseline. The owner's one prototype database is
aligned by adding the missing objects and recording the new checksum. The schema does
not list annotation types. The registry in `event_types.rs` does, and the schema only
ties the prefix `suspected_` to an unconfirmed verification.

**Where the prototype rule ends (2026-12-27).** The tags `v0.1.x` are prototype
releases of one installation: the owner's bench, whose database is aligned with
an edited baseline by `scripts/database/addobjects.py` after a backup and a rehearsal on a
copy ([local bench](../operations/local-bench.md#update)). No other installation
is supported, so no upgrade path from an older `0001` checksum exists or is
promised; an unknown database is refused by `sqlx` and left unchanged. The rule
ends with the first release meant for another installation: from then on
`0001_initial.sql` is frozen and every change is a new forward migration with
its own number, tested from a copy of each supported starting state.

The automatic backup in `storage::migrate::run` precedes that upgrade. It also
runs on a fresh create:
`HubDb::connect` sets `journal_mode = WAL`, which writes the 4 KiB header before
migration, so a brand-new database is non-empty and gets a 4 KiB backup of
nothing. Harmless, and pinned by
`migrate::tests::a_fresh_file_database_is_backed_up_before_its_first_migration`
so the assumption is not re-invented.

## Alternatives considered

**`rusqlite` with `spawn_blocking`.** Rejected: workable, but every repository
call becomes a closure across a thread boundary, which makes transactions
awkward to compose and error handling noisier. `sqlx` compile-time query
verification is also a real defect-prevention win for a schema this size.

**Dedup in an in-memory LRU.** Rejected outright: it does not survive a restart,
which is precisely the SAFETY-010 case. Considered as a *cache in front of* the
table and rejected as premature - the table lookup is a primary-key hit.

**Storing timestamps as ISO-8601 TEXT.** Rejected: larger indexes, string
comparison, and it invites accidental local-time storage.

**Event-sourcing the whole Hub.** Rejected as over-engineering for one plant,
though the outbox is an event log for the subset that matters.

**Postgres at the Hub.** Rejected: a second supervised process and a network
socket, to serve one writer at tens of writes per minute.

## Consequences

Positive:

- Crash safety is a property of the transaction boundary, not of careful coding.
- Backup is `sqlite3 hub.sqlite ".backup out.sqlite"` or a file copy of a
  checkpointed WAL - trivial to automate.
- `sqlx::query!` means a schema change that breaks a query fails the build.

Negative, accepted:

- `sqlx::query!` requires a database at compile time or a checked-in
  `.sqlx/` offline cache. We check in the offline cache and CI verifies it is
  current (issue M3-004), which is one more thing that can go stale.
- SQLite has no native `TIMESTAMPTZ`, `UUID`, or `JSONB`; we use TEXT/INTEGER
  and validate in Rust.
- (Superseded 2026-12-27 by "Writers".) A single-writer design means a future need for concurrent writers is a
  refactor, not a configuration change. Judged very unlikely at this scale.

## Risks

- **SD card wear on a Pi.** WAL + `synchronous=NORMAL` + 90-day retention keeps
  write volume low, but SD cards remain the most likely hardware failure.
  *Mitigation:* documented recommendation to place the database on internal or
  USB storage ([deployment-model.md](../architecture/deployment-model.md) §2),
  and a documented backup procedure (issue M13-008).
- **Migration failure on a Node with real history.** *Mitigation:* migrations
  are forward-only and additive; a pre-migration backup is taken automatically
  when the schema version changes (issue M3-003).
- **`processed_messages` growth if the retention task dies.** *Mitigation:* the
  retention task is supervised like every other task; its failure exits the
  process (failure-model §3.6), and `storage_bytes` is a monitored gauge.

## Follow-up

- [PRD 030](../prd/030-hub-ingestion-and-storage.md) - full data model requirements.
- M3-003…M3-010 implement schema, migrations, repositories, and the dedup transaction.
- [ADR-005](005-cloud-event-model-and-idempotency.md) - the corresponding cloud schema.
