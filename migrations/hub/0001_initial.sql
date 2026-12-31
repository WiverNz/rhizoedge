-- Canonical pre-release baseline for the Rhizo Edge SQLite schema.
-- This is the complete schema. Once the first release or deployment
-- exists, this file is immutable; all later schema changes require a new
-- forward-only numbered migration.
--
-- Column order here is asserted by
-- `storage::migrate::tests::canonical_baseline_contains_the_final_schema`.
-- Nothing reads a row positionally, so a change is not a correctness bug - but
-- it is schema churn, and the test is where that conversation happens.

CREATE TABLE nodes (
    node_id TEXT PRIMARY KEY, name TEXT, firmware_version TEXT, boot_id TEXT,
    last_sequence INTEGER, status TEXT NOT NULL DEFAULT 'unknown',
    clock_synced INTEGER NOT NULL DEFAULT 0, last_seen_at INTEGER,
    desired_config_version INTEGER NOT NULL DEFAULT 0, applied_config_version INTEGER,
    created_at INTEGER NOT NULL, status_json TEXT, status_boot_generation INTEGER,
    status_sequence INTEGER, status_lwt_message_id TEXT, protocol_version INTEGER,
    uptime_ms INTEGER, free_heap_bytes INTEGER, rssi_dbm INTEGER,
    sensors_json TEXT NOT NULL DEFAULT '[]',
    telemetry_interval_seconds INTEGER NOT NULL DEFAULT 300, drift_since INTEGER,
    connectivity_mode TEXT NOT NULL DEFAULT 'connected', isolation_started_at INTEGER,
    last_time_sync_at INTEGER, power_mode TEXT NOT NULL DEFAULT 'always_on',
    wake_interval_seconds INTEGER, sleep_received_at INTEGER, expected_wake_at INTEGER,
    overdue_at INTEGER, missed_wake_count INTEGER NOT NULL DEFAULT 0,
    -- When status_json arrived: the last status the Node wrote itself, never a
    -- Last Will.
    status_received_at INTEGER,
    -- The whole configuration the Hub last committed for this Node, stored
    -- before it is published (MOD-11): what a partial change and a
    -- republication start from. Never a basis for enabling a pump: those
    -- paths always send it disabled.
    desired_config_json TEXT CHECK (desired_config_json IS NULL OR json_type(desired_config_json) = 'object'),
    -- The version that introduced the current peripherals block. Later
    -- changes repeat the block until the Node applied a version carrying it.
    peripherals_sent_version INTEGER,
    -- The newest applied version that carried a peripherals block, set by
    -- `nodes_peripherals_confirmed` below: the block of every version up to it
    -- has reached the Node.
    peripherals_confirmed_version INTEGER
);
CREATE TABLE plant_profiles (profile_id TEXT PRIMARY KEY, name TEXT NOT NULL, profile_json TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE plants (
    plant_id TEXT PRIMARY KEY, profile_id TEXT REFERENCES plant_profiles(profile_id),
    name TEXT NOT NULL, species TEXT, pot_volume_ml REAL, soil_type TEXT,
    auto_watering_enabled INTEGER NOT NULL DEFAULT 0, lockout_reason TEXT,
    lockout_since INTEGER, created_at INTEGER NOT NULL, deleted_at INTEGER,
    applied_preset_id TEXT, applied_catalogue_version INTEGER,
    -- Who cleared a lockout, and when. An explicit reset is an operator action
    -- and the record of it is what makes SAFETY-003's "explicit" half auditable.
    lockout_cleared_by TEXT, lockout_cleared_at INTEGER,
    -- A lockout held for a fixed period regardless of whether its condition
    -- still holds. F-060-51's forward clock step is the only writer:
    -- `Uncertain` is otherwise auto-clearing, and a clock step must hold the
    -- plant for one cooldown even though the inputs look fine the instant
    -- afterwards.
    lockout_until INTEGER
);
CREATE TABLE processed_messages (message_id TEXT PRIMARY KEY, node_id TEXT NOT NULL, kind TEXT NOT NULL, received_at INTEGER NOT NULL);
CREATE INDEX idx_processed_received ON processed_messages(received_at);
CREATE TABLE measurements (
    id INTEGER PRIMARY KEY AUTOINCREMENT, node_id TEXT NOT NULL REFERENCES nodes(node_id),
    sensor_id TEXT, point TEXT NOT NULL DEFAULT 'default', kind TEXT NOT NULL,
    value_num REAL, value_bool INTEGER, unit TEXT NOT NULL, quality TEXT NOT NULL,
    calibration_ref TEXT, received_at INTEGER NOT NULL, node_time_ms INTEGER,
    boot_id TEXT, sequence INTEGER, batch_id TEXT NOT NULL,
    origin TEXT NOT NULL DEFAULT 'live', source_message_id TEXT, sample_index INTEGER,
    -- How received_at, the reading's place on the timeline, was obtained:
    -- 'arrival' (when the Hub received it; late for readings buffered offline
    -- by firmware that does not report age_ms), 'node_clock' (the Node's
    -- synchronised clock at publish minus age_ms) or 'arrival_offset' (arrival
    -- minus age_ms; late by the transit time only). Arrival itself stays in
    -- processed_messages.received_at.
    time_basis TEXT NOT NULL DEFAULT 'arrival'
);
CREATE INDEX idx_meas_lookup ON measurements(node_id, point, kind, received_at DESC);
-- Finds the newest row of each exact stream without reading its history.
CREATE INDEX idx_meas_stream ON measurements(node_id, point, kind, sensor_id, received_at);
CREATE INDEX idx_meas_time ON measurements(received_at);
CREATE INDEX idx_meas_batch ON measurements(batch_id);
CREATE UNIQUE INDEX uq_measurement_batch_sample ON measurements(node_id, batch_id, sample_index) WHERE sample_index IS NOT NULL;
CREATE TABLE actuator_states (id INTEGER PRIMARY KEY AUTOINCREMENT, message_id TEXT NOT NULL UNIQUE, node_id TEXT NOT NULL, actuator_id TEXT NOT NULL, kind TEXT NOT NULL, state_json TEXT NOT NULL, received_at INTEGER NOT NULL, node_time_ms INTEGER, boot_id TEXT, sequence INTEGER);
CREATE INDEX idx_actuator_latest ON actuator_states(node_id, actuator_id, id);
CREATE TABLE command_results (message_id TEXT PRIMARY KEY, command_id TEXT NOT NULL, node_id TEXT NOT NULL, result_json TEXT NOT NULL, received_at INTEGER NOT NULL, node_time_ms INTEGER, boot_id TEXT, sequence INTEGER);
CREATE UNIQUE INDEX uq_command_result_command ON command_results(command_id);
CREATE INDEX idx_results_node_time ON command_results(node_id, received_at DESC);
CREATE TABLE node_events (event_id TEXT PRIMARY KEY, node_id TEXT NOT NULL, kind TEXT NOT NULL, severity TEXT NOT NULL, detail_json TEXT, occurred_at INTEGER NOT NULL, received_at INTEGER, boot_id TEXT, node_seq INTEGER, origin TEXT NOT NULL DEFAULT 'hub');
CREATE INDEX idx_node_events_node_time ON node_events(node_id, occurred_at DESC);
CREATE INDEX idx_node_events_replay ON node_events(node_id, boot_id, node_seq);
-- Finds one Node's events of some kinds, as the chart and the view below do.
CREATE INDEX idx_node_events_kind ON node_events(node_id, kind, occurred_at);
-- The event registry in `event_types.rs`, copied here so SQL can search and
-- filter by category and group. Hub rewrites it at every start: never edit it.
-- `recordable` 0 is a type only a Node, the Hub or a detector records.
CREATE TABLE event_types (
    type_id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    category TEXT NOT NULL,
    category_group TEXT NOT NULL,
    icon TEXT NOT NULL,
    recordable INTEGER NOT NULL CHECK (recordable IN (0, 1))
) WITHOUT ROWID;
-- Every event with its type, category and group: Node events, annotations
-- that are not deleted, and pump runs, as the timeline API classifies them.
-- A Node kind that is not a timeline event, such as the hourly
-- `reconciling`, has no category. An offline status the Node sent with
-- reason "shutdown" is a shutdown, never a lost connection.
CREATE VIEW events_by_category AS
SELECT 'node_event' AS source, e.event_id AS id, e.node_id, NULL AS plant_id,
       e.occurred_at AS started_at, NULL AS ended_at, t.type_id AS type, e.kind AS stored_kind,
       t.category, t.category_group, e.severity, e.detail_json, e.origin
FROM node_events e
LEFT JOIN event_types t ON t.recordable = 0 AND t.type_id = CASE
    WHEN e.kind = 'offline' AND (CASE WHEN json_valid(e.detail_json)
        THEN json_extract(e.detail_json, '$.reason') END) = 'shutdown' THEN 'node_shutdown'
    ELSE e.kind END
UNION ALL
SELECT 'annotation', a.annotation_id, a.node_id, a.plant_id, a.started_at, a.ended_at,
       a.event_type, a.event_type, coalesce(t.category, 'other'), coalesce(t.category_group, 'other'),
       NULL, a.details_json, a.origin
FROM annotations a LEFT JOIN event_types t ON t.type_id = a.event_type
WHERE a.deleted_at IS NULL
UNION ALL
SELECT 'pump_run', w.watering_event_id, w.node_id, w.plant_id, w.started_at, w.completed_at,
       CASE WHEN w.mode = 'detected' THEN 'suspected_watering' ELSE 'pump_run' END, w.mode,
       CASE WHEN w.mode = 'detected' THEN 'suspected_watering'
            WHEN w.origin = 'offline_autonomous' OR w.mode = 'automatic' THEN 'automatic_watering'
            WHEN w.mode IN ('manual', 'recommended') THEN 'manual_watering'
            ELSE 'other' END,
       CASE WHEN w.mode IN ('detected', 'automatic', 'manual', 'recommended')
                 OR w.origin = 'offline_autonomous' THEN 'watering'
            ELSE 'other' END,
       w.status, w.reason_json, w.origin
FROM watering_events w;
CREATE TABLE history_gaps (gap_id TEXT PRIMARY KEY, node_id TEXT NOT NULL, boot_id TEXT NOT NULL, from_seq INTEGER NOT NULL, to_seq INTEGER NOT NULL, lost_count INTEGER NOT NULL, tier TEXT NOT NULL, reported_at INTEGER NOT NULL);
-- `complete` records only the sender's final-batch marker. It is not proof of
-- a contiguous committed prefix and must never be used alone as reconciliation.
CREATE TABLE replay_progress (node_id TEXT NOT NULL, boot_id TEXT NOT NULL, through_node_seq INTEGER, complete INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL, PRIMARY KEY(node_id, boot_id));
CREATE TABLE quarantined_messages (id INTEGER PRIMARY KEY AUTOINCREMENT, node_id TEXT, topic TEXT NOT NULL, payload BLOB, error TEXT NOT NULL, received_at INTEGER NOT NULL);
CREATE TABLE commands (command_id TEXT PRIMARY KEY, node_id TEXT NOT NULL, plant_id TEXT REFERENCES plants(plant_id), kind TEXT NOT NULL, requested_ml REAL, mode TEXT NOT NULL, issued_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, status TEXT NOT NULL, published_at INTEGER, settled_at INTEGER, reason TEXT);
CREATE INDEX idx_commands_open ON commands(status, expires_at);
CREATE TABLE watering_events (watering_event_id TEXT PRIMARY KEY, plant_id TEXT REFERENCES plants(plant_id), node_id TEXT, command_id TEXT UNIQUE REFERENCES commands(command_id), mode TEXT NOT NULL, origin TEXT NOT NULL DEFAULT 'hub_command', started_at INTEGER NOT NULL, completed_at INTEGER, requested_ml REAL, delivered_ml REAL, status TEXT NOT NULL, reason_json TEXT);
CREATE INDEX idx_watering_plant_time ON watering_events(plant_id, completed_at DESC);
CREATE INDEX idx_watering_node_time ON watering_events(node_id, completed_at DESC);
CREATE TABLE node_capabilities (node_id TEXT NOT NULL REFERENCES nodes(node_id), capability_id TEXT NOT NULL, class TEXT NOT NULL, kinds_json TEXT NOT NULL, point TEXT, limits_json TEXT, declared_at INTEGER NOT NULL, PRIMARY KEY(node_id, capability_id));
-- Names people give to the Hub and to components (api/names.rs). A Node's name is
-- nodes.name. Labels only: ids stay the keys, and no name reaches a Node.
CREATE TABLE hub_settings (singleton INTEGER PRIMARY KEY CHECK (singleton = 1), name TEXT);
CREATE TABLE component_names (node_id TEXT NOT NULL REFERENCES nodes(node_id), component_id TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY(node_id, component_id));
-- The last drawing of a Node's wiring and pictures of parts, brought from Bench
-- Wiring by an optional program (api/wiring.rs). A drawing shows intent, never
-- that something is connected. `checked_at`: when the source last had the same.
CREATE TABLE node_wiring (node_id TEXT PRIMARY KEY REFERENCES nodes(node_id), revision TEXT NOT NULL, wiring_json TEXT NOT NULL, synced_at INTEGER NOT NULL, checked_at INTEGER NOT NULL, problem TEXT);
CREATE TABLE part_pictures (bench_type TEXT PRIMARY KEY, version TEXT NOT NULL, view_box TEXT NOT NULL, svg TEXT NOT NULL);
-- What Bench Wiring says about a type of part, for the hardware catalog.
CREATE TABLE part_details (bench_type TEXT PRIMARY KEY, version TEXT NOT NULL, details_json TEXT NOT NULL);
-- Every change asked for through the API, refused ones included (api/audit.rs).
-- `status` stays NULL when no answer was sent, so the outcome is unknown. There
-- are no users yet: `source` is the page or program that asked, not a person.
CREATE TABLE audit_log (id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, method TEXT NOT NULL, path TEXT NOT NULL, source TEXT NOT NULL, body TEXT, status INTEGER, code TEXT);
-- Answers already given to a request with an Idempotency-Key (api/audit.rs). A
-- row without an answer means the outcome is unknown, and is never repeated.
CREATE TABLE idempotency_keys (key TEXT PRIMARY KEY, path TEXT NOT NULL, body BLOB NOT NULL, created_at INTEGER NOT NULL, status INTEGER, answer BLOB);
-- Grow-light channels (lighting.rs). Hub decides the level and renews a short
-- Node-side lease; the Node turns a channel off when the lease ends.
-- Schedule minutes are local to a fixed utc_offset_minutes; DST is not followed.
CREATE TABLE light_channels (
    node_id TEXT NOT NULL REFERENCES nodes(node_id),
    actuator_id TEXT NOT NULL,
    mode TEXT NOT NULL DEFAULT 'off' CHECK(mode IN ('off','manual','schedule','adaptive')),
    manual_output INTEGER NOT NULL DEFAULT 0 CHECK(manual_output BETWEEN 0 AND 100),
    manual_until INTEGER,
    schedule_on_minute INTEGER CHECK(schedule_on_minute BETWEEN 0 AND 1439),
    schedule_off_minute INTEGER CHECK(schedule_off_minute BETWEEN 0 AND 1439),
    schedule_output INTEGER NOT NULL DEFAULT 100 CHECK(schedule_output BETWEEN 0 AND 100),
    utc_offset_minutes INTEGER NOT NULL DEFAULT 0,
    last_sent_output INTEGER,
    last_sent_at INTEGER,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(node_id, actuator_id)
);
CREATE TABLE sensor_bindings (binding_id TEXT PRIMARY KEY, plant_id TEXT NOT NULL REFERENCES plants(plant_id) ON DELETE CASCADE, node_id TEXT NOT NULL, sensor_id TEXT NOT NULL, point TEXT NOT NULL DEFAULT 'default', kind TEXT NOT NULL, role TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE INDEX idx_binding_plant ON sensor_bindings(plant_id, role);
CREATE UNIQUE INDEX uq_binding_control ON sensor_bindings(plant_id) WHERE role='control';
CREATE TABLE actuator_bindings (plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id) ON DELETE CASCADE, node_id TEXT NOT NULL, actuator_id TEXT NOT NULL, kind TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE measurement_policies (plant_id TEXT NOT NULL REFERENCES plants(plant_id) ON DELETE CASCADE, kind TEXT NOT NULL, target_min REAL, target_max REAL, warning_low REAL, warning_high REAL, critical_low REAL, critical_high REAL, stale_after_ms INTEGER NOT NULL, hysteresis REAL, confirm_duration_ms INTEGER, updated_at INTEGER NOT NULL, PRIMARY KEY(plant_id,kind));
CREATE TABLE offline_policies (plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id) ON DELETE CASCADE, policy_version INTEGER NOT NULL, enabled INTEGER NOT NULL DEFAULT 0, policy_json TEXT NOT NULL, published_at INTEGER, applied_version INTEGER, applied_at INTEGER, updated_at INTEGER NOT NULL);
-- `pre_dose_vwc` and `pre_dose_grams` are the readings taken immediately before
-- the current cycle's first dose: recovery is judged against these (F-060-32),
-- and so is no-delivery detection (F-060-33), which needs a weight baseline as
-- well as a moisture one.
CREATE TABLE irrigation_state (plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id), state TEXT NOT NULL, state_since INTEGER NOT NULL, doses_this_cycle INTEGER NOT NULL DEFAULT 0, cycle_started_at INTEGER, last_cycle_completed_at INTEGER, wait_until INTEGER, active_command_id TEXT REFERENCES commands(command_id), updated_at INTEGER NOT NULL, pre_dose_vwc REAL, pre_dose_grams REAL);

-- A dose an operator asked for while the Node was asleep.
--
-- `commands` deliberately has **no** matching column. An intent is not a command: no
-- `command_id` exists until delivery, so there is still exactly one
-- persist-before-publish moment per command and a delivery retry still reuses
-- the id allocated at that moment (SAFETY-001, SAFETY-010).
--
-- `command_id` is nullable and stays NULL until the wake that mints the real
-- command, which is the shape a reviewer checks this was implemented correctly.
-- `intent_expires_at` is the **Hub's** clock and never reaches a Node; the
-- wire TTL is unchanged at 120 s and is what the Node validates (SAFETY-002).
CREATE TABLE command_intents (
    intent_id TEXT PRIMARY KEY,
    plant_id TEXT NOT NULL REFERENCES plants(plant_id),
    node_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    requested_ml REAL NOT NULL,
    mode TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    intent_expires_at INTEGER NOT NULL,
    expected_delivery_after INTEGER,
    state TEXT NOT NULL,
    command_id TEXT REFERENCES commands(command_id),
    refusal_reason TEXT,
    settled_at INTEGER,
    updated_at INTEGER NOT NULL
);

-- At most one open water intent per plant. The rolling cap would bound the total
-- anyway, but arriving at the cap by accident is not a design (ADR-018 §3).
CREATE UNIQUE INDEX uq_open_water_intent
    ON command_intents(plant_id)
    WHERE state = 'pending_for_node_wake' AND kind = 'water';
CREATE INDEX idx_intents_open ON command_intents(state, intent_expires_at);
CREATE TABLE pending_cloud_events (event_id TEXT PRIMARY KEY, kind TEXT NOT NULL, value_tier TEXT NOT NULL, payload_json TEXT NOT NULL, status TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, next_attempt_at INTEGER NOT NULL, last_error TEXT, created_at INTEGER NOT NULL, synced_at INTEGER);
CREATE INDEX idx_outbox_ready ON pending_cloud_events(status,next_attempt_at);
CREATE TABLE cloud_sync_settings (singleton INTEGER PRIMARY KEY CHECK(singleton=1), enabled INTEGER NOT NULL DEFAULT 0, outbox_max_rows INTEGER NOT NULL DEFAULT 500000);
INSERT INTO cloud_sync_settings(singleton,enabled,outbox_max_rows) VALUES(1,0,500000);

CREATE TABLE node_isolation_periods (id INTEGER PRIMARY KEY AUTOINCREMENT, node_id TEXT NOT NULL REFERENCES nodes(node_id), started_at INTEGER NOT NULL, ended_at INTEGER, duration_ms INTEGER);
CREATE INDEX idx_node_isolation_periods ON node_isolation_periods(node_id, started_at DESC);
CREATE INDEX idx_nodes_sleep_deadline ON nodes(overdue_at) WHERE connectivity_mode = 'sleeping';
CREATE INDEX idx_plants_live ON plants(deleted_at);

CREATE TABLE plant_dry_state (plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id) ON DELETE CASCADE, dry_ms INTEGER NOT NULL DEFAULT 0, last_sample_at INTEGER, updated_at INTEGER NOT NULL);
CREATE TABLE sensor_stuck_state (node_id TEXT NOT NULL, sensor_id TEXT NOT NULL, point TEXT NOT NULL, kind TEXT NOT NULL, last_bits INTEGER, last_bool INTEGER, last_received_at INTEGER, repeats INTEGER NOT NULL DEFAULT 0, reported INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL, PRIMARY KEY(node_id,sensor_id,point,kind));
CREATE TABLE plant_state_current (plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id) ON DELETE CASCADE, state TEXT NOT NULL, since INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE plant_events (event_id TEXT PRIMARY KEY, plant_id TEXT, kind TEXT NOT NULL, severity TEXT NOT NULL, detail_json TEXT, occurred_at INTEGER NOT NULL);
CREATE INDEX idx_plant_events_time ON plant_events(plant_id, occurred_at DESC);
CREATE TABLE plant_recommendations (id INTEGER PRIMARY KEY AUTOINCREMENT, plant_id TEXT NOT NULL, decision TEXT NOT NULL, recommended_ml REAL, confidence REAL NOT NULL, reasons_json TEXT NOT NULL, blocked_by TEXT, evaluated_at INTEGER NOT NULL);
CREATE INDEX idx_reco_plant_time ON plant_recommendations(plant_id, evaluated_at DESC);
CREATE TABLE plant_threshold_state (plant_id TEXT NOT NULL REFERENCES plants(plant_id) ON DELETE CASCADE, kind TEXT NOT NULL, severity TEXT NOT NULL, candidate TEXT, candidate_since INTEGER, updated_at INTEGER NOT NULL, PRIMARY KEY(plant_id,kind));

-- One row per independent lockout reason, so no writer can displace another's
-- (ADR-021). `latch` is removed only by an operator clearing that one reason;
-- `hold` expires by time only. Derived conditions (stale data, tank low, ...)
-- are re-evaluated on every pass and are never recorded here.
CREATE TABLE plant_lockouts (
    plant_id TEXT NOT NULL REFERENCES plants(plant_id),
    reason TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('latch', 'hold')),
    since INTEGER NOT NULL,
    hold_until INTEGER,
    CHECK ((kind = 'hold') = (hold_until IS NOT NULL)),
    PRIMARY KEY (plant_id, reason)
);

-- Raw readings that define a plant's relative moisture index (M10-006). They
-- belong to one probe in one pot, so the row names the bound stream: another
-- control binding does not match it and the index is off. Either reading may be
-- missing until it has been recorded.
CREATE TABLE plant_moisture_reference (
    plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id),
    node_id TEXT NOT NULL,
    sensor_id TEXT NOT NULL,
    point TEXT NOT NULL,
    dry_raw REAL,
    dry_at INTEGER,
    wet_raw REAL,
    wet_at INTEGER
);

-- User and detector annotations on a Node timeline (M12-009).
--
-- Pump runs and Node events are not copied here. `watering_events`,
-- `command_results` and `node_events` stay their only record, and the API
-- merges them when it reads a timeline.
CREATE TABLE annotations (
    annotation_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL REFERENCES nodes(node_id),
    plant_id TEXT REFERENCES plants(plant_id),
    sensor_id TEXT,
    point TEXT,
    -- Any id from the registry in `event_types.rs`. A new type needs no change
    -- here. The prefix `suspected_` marks an inference, see below.
    event_type TEXT NOT NULL CHECK (length(event_type) BETWEEN 1 AND 64),
    -- `external` is kept free for a later import, such as a weather service.
    origin TEXT NOT NULL CHECK (origin IN ('user', 'detector', 'external')),
    verification TEXT NOT NULL CHECK (verification IN ('user_reported', 'suspected', 'user_confirmed', 'dismissed', 'source_reported')),
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    -- How far off `started_at` may be. NULL means the time is exact.
    uncertainty_ms INTEGER CHECK (uncertainty_ms > 0),
    volume_ml REAL CHECK (volume_ml > 0),
    note TEXT,
    -- Optional structured details, such as wind speed or a new location.
    details_json TEXT CHECK (json_type(details_json) = 'object'),
    -- What the detector or source reported. NULL for a user's own event.
    evidence_json TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    deleted_at INTEGER,
    CHECK (ended_at IS NULL OR ended_at > started_at),
    CHECK ((sensor_id IS NULL) = (point IS NULL)),
    CHECK ((origin = 'user') = (evidence_json IS NULL)),
    CHECK ((origin = 'user') = (verification = 'user_reported')),
    CHECK ((origin = 'external') = (verification = 'source_reported')),
    -- An inference is never stored as a confirmed event, or the reverse.
    CHECK ((substr(event_type, 1, 10) = 'suspected_') = (verification IN ('suspected', 'dismissed'))),
    CHECK (origin = 'user' OR deleted_at IS NULL)
);
CREATE INDEX idx_annotations_node_time ON annotations(node_id, started_at DESC);

-- Who wrote a row and what a detector saw are facts about the past.
CREATE TRIGGER annotations_provenance BEFORE UPDATE OF annotation_id, node_id, origin, evidence_json, created_at ON annotations
BEGIN SELECT RAISE(ABORT, 'annotation provenance is immutable'); END;
CREATE TRIGGER annotations_no_delete BEFORE DELETE ON annotations
BEGIN SELECT RAISE(ABORT, 'annotations are deleted by deleted_at'); END;

-- One row per change, written in the same transaction as the change.
CREATE TABLE annotation_revisions (
    annotation_id TEXT NOT NULL REFERENCES annotations(annotation_id),
    revision INTEGER NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('created', 'updated', 'confirmed', 'dismissed', 'reopened', 'deleted')),
    at INTEGER NOT NULL,
    snapshot_json TEXT NOT NULL,
    PRIMARY KEY (annotation_id, revision)
);
CREATE TRIGGER annotation_revisions_no_update BEFORE UPDATE ON annotation_revisions
BEGIN SELECT RAISE(ABORT, 'annotation history is immutable'); END;
CREATE TRIGGER annotation_revisions_no_delete BEFORE DELETE ON annotation_revisions
BEGIN SELECT RAISE(ABORT, 'annotation history is immutable'); END;

-- Summaries of `measurements` for long-term history (M13-010). A stream is one
-- exact source, so faults, suspect values, replay and each calibration are
-- counted apart. Empty text stands for an absent sensor or calibration.
CREATE TABLE measurement_streams (
    stream_id INTEGER PRIMARY KEY,
    node_id TEXT NOT NULL,
    point TEXT NOT NULL,
    kind TEXT NOT NULL,
    sensor_id TEXT NOT NULL,
    unit TEXT NOT NULL,
    quality TEXT NOT NULL,
    calibration_ref TEXT NOT NULL,
    origin TEXT NOT NULL,
    UNIQUE (node_id, point, kind, sensor_id, unit, quality, calibration_ref, origin)
);
CREATE TABLE measurement_rollups (
    resolution_s INTEGER NOT NULL,
    stream_id INTEGER NOT NULL REFERENCES measurement_streams(stream_id),
    bucket_at INTEGER NOT NULL,
    -- Stored rows, and those of them with a value.
    n INTEGER NOT NULL,
    valid INTEGER NOT NULL,
    sum REAL NOT NULL,
    min REAL,
    max REAL,
    first_at INTEGER NOT NULL,
    last_at INTEGER NOT NULL,
    breaks INTEGER NOT NULL,
    PRIMARY KEY (resolution_s, stream_id, bucket_at)
) WITHOUT ROWID;
-- How far the summaries reach, by raw row id, and from when each tier is whole.
CREATE TABLE telemetry_storage (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    rolled_up_id INTEGER NOT NULL DEFAULT 0,
    raw_from INTEGER NOT NULL DEFAULT 0,
    minute_from INTEGER NOT NULL DEFAULT 0,
    quarter_from INTEGER NOT NULL DEFAULT 0
);
INSERT INTO telemetry_storage(singleton) VALUES(1);

-- What the owner adds about plants and hardware (PRD 132). Kept apart from the
-- built-in catalogs, which come with the program and change with an update:
-- nothing here is written by an update, and nothing here changes a catalog.

-- Pictures the owner took. The bytes are in `photo_data`, so a copy of this
-- database is a copy of the pictures. Each was decoded and encoded again on
-- upload, which leaves out EXIF, GPS and every other piece of metadata.
-- `cloud_allowed` stays 0 until the owner agrees; nothing sends a picture today.
CREATE TABLE photos (
    photo_id TEXT PRIMARY KEY,
    subject_kind TEXT NOT NULL CHECK (subject_kind IN ('plant', 'species', 'hardware_model', 'equipment')),
    subject_id TEXT NOT NULL,
    taken_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    mime TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    caption TEXT,
    cloud_allowed INTEGER NOT NULL DEFAULT 0 CHECK (cloud_allowed IN (0, 1)),
    -- 'manual' upload or 'camera' capture, and the camera that took it.
    source TEXT NOT NULL DEFAULT 'manual' CHECK (source IN ('manual', 'camera')),
    camera_id TEXT
);
CREATE INDEX idx_photos_subject ON photos(subject_kind, subject_id, taken_at DESC);
CREATE TABLE photo_data (
    photo_id TEXT NOT NULL REFERENCES photos(photo_id) ON DELETE CASCADE,
    variant TEXT NOT NULL CHECK (variant IN ('full', 'thumb')),
    bytes BLOB NOT NULL,
    PRIMARY KEY (photo_id, variant)
) WITHOUT ROWID;
-- Species the owner described, offered next to the built-in plant catalog.
CREATE TABLE user_species (
    species_id TEXT PRIMARY KEY,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
    scientific_name TEXT,
    description TEXT,
    photo_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER
);
-- What a plant row does not hold: a description, the owner's species and the
-- picture on its card. A missing row means none of them.
CREATE TABLE plant_details (
    plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id),
    description TEXT,
    user_species_id TEXT REFERENCES user_species(species_id),
    cover_photo_id TEXT,
    updated_at INTEGER NOT NULL
);
-- Models of hardware the owner added. A model never makes a driver: `driver_model`
-- only links it to a model of the built-in catalog that has one.
CREATE TABLE hardware_models (
    model_id TEXT PRIMARY KEY,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
    category TEXT NOT NULL,
    manufacturer TEXT,
    model TEXT,
    description TEXT,
    specs_json TEXT NOT NULL DEFAULT '{}' CHECK (json_type(specs_json) = 'object'),
    interfaces_json TEXT NOT NULL DEFAULT '[]' CHECK (json_type(interfaces_json) = 'array'),
    doc_url TEXT,
    driver_model TEXT,
    photo_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER
);
-- Pieces of hardware the owner registered by hand: a lamp, a tank, a pot. Where
-- it stands is not how it is wired: `connection_json` is only what the owner
-- said about wiring, and empty means nothing was said.
CREATE TABLE equipment (
    equipment_id TEXT PRIMARY KEY,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
    category TEXT NOT NULL,
    catalog_id TEXT,
    model_id TEXT REFERENCES hardware_models(model_id),
    manufacturer TEXT,
    model TEXT,
    specs_json TEXT NOT NULL DEFAULT '{}' CHECK (json_type(specs_json) = 'object'),
    notes TEXT,
    location TEXT,
    at_hub INTEGER NOT NULL DEFAULT 0 CHECK (at_hub IN (0, 1)),
    node_id TEXT,
    connection_json TEXT CHECK (connection_json IS NULL OR json_type(connection_json) = 'object'),
    plan_state TEXT NOT NULL DEFAULT 'installed' CHECK (plan_state IN ('installed', 'planned')),
    photo_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_equipment_node ON equipment(node_id);
CREATE TABLE equipment_plants (
    equipment_id TEXT NOT NULL REFERENCES equipment(equipment_id) ON DELETE CASCADE,
    plant_id TEXT NOT NULL REFERENCES plants(plant_id),
    PRIMARY KEY (equipment_id, plant_id)
) WITHOUT ROWID;
-- Where the owner put things on the diagram of a Node, and the categories they
-- hid. A Bench Wiring drawing never writes here, so a new drawing keeps it.
CREATE TABLE diagram_layouts (
    node_id TEXT PRIMARY KEY,
    layout_json TEXT NOT NULL CHECK (json_type(layout_json) = 'object'),
    updated_at INTEGER NOT NULL
);
-- A Component out of service (M13-032): no faults and no use for control while
-- the row exists. Watering that needs it is refused as if it were missing.
CREATE TABLE component_service (
    node_id TEXT NOT NULL,
    component_id TEXT NOT NULL,
    since INTEGER NOT NULL,
    source TEXT NOT NULL,
    note TEXT,
    PRIMARY KEY (node_id, component_id)
) WITHOUT ROWID;
-- The Component setup the owner wants on a Node, what the Node last confirmed,
-- and the one before it to go back to. `sent_version` is the `config_version`
-- that carried it; applied only when the Node reports that version.
CREATE TABLE node_component_plans (
    node_id TEXT PRIMARY KEY,
    revision INTEGER NOT NULL,
    desired_json TEXT NOT NULL CHECK (json_type(desired_json) = 'object'),
    desired_at INTEGER NOT NULL,
    sent_version INTEGER,
    sent_json TEXT,
    sent_at INTEGER,
    applied_json TEXT,
    applied_at INTEGER,
    previous_json TEXT,
    problem TEXT,
    -- The peripherals block the sent plan expects to see applied (MOD-11),
    -- kept with the plan so its confirmation never depends on bounded history.
    sent_block_json TEXT CHECK (sent_block_json IS NULL OR json_type(sent_block_json) = 'object')
);
-- Photos of plants waiting to reach the Cloud, one row per photo (PRD 132).
-- `action` is what the Cloud must do next: an upload of the version `sha256`,
-- or a deletion, which replaces a pending upload. A transient failure moves
-- `next_attempt_at`; a refusal of the Cloud is kept in `state` 'rejected' and
-- not retried. Without consent this would need the owner's yes (M14-017).
CREATE TABLE photo_sync (
    photo_id TEXT PRIMARY KEY,
    action TEXT NOT NULL CHECK (action IN ('upload', 'delete')),
    sha256 TEXT,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'synced', 'rejected')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    last_error TEXT,
    queued_at INTEGER NOT NULL,
    synced_at INTEGER
) WITHOUT ROWID;
CREATE INDEX idx_photo_sync_ready ON photo_sync(state, next_attempt_at);

-- Grow lights (ADR-029, PRD 170). A lamp is a piece of hardware of category
-- grow_light; this row says how it is integrated and lit. `integration` is
-- manual (a person switches it), monitored (sensors watch it) or controlled
-- (a Node channel `node_id`/`actuator_id` switches it). `strategy` is how it
-- is lit; only a controlled lamp is ever commanded. The limits are the Hub's
-- own, applied before a command; the Node keeps its own limits as well.
-- `adaptive_confirmed_at` is the owner's yes to Adaptive Eco: without it the
-- Hub never runs it.
CREATE TABLE grow_lights (
    equipment_id TEXT PRIMARY KEY REFERENCES equipment(equipment_id) ON DELETE CASCADE,
    integration TEXT NOT NULL DEFAULT 'manual' CHECK (integration IN ('manual', 'monitored', 'controlled')),
    lamp_type TEXT,
    control_methods_json TEXT NOT NULL DEFAULT '[]' CHECK (json_type(control_methods_json) = 'array'),
    supply_equipment_id TEXT REFERENCES equipment(equipment_id) ON DELETE SET NULL,
    controller_equipment_id TEXT REFERENCES equipment(equipment_id) ON DELETE SET NULL,
    node_id TEXT,
    actuator_id TEXT,
    strategy TEXT NOT NULL DEFAULT 'manual' CHECK (strategy IN ('manual', 'scheduled', 'adaptive_eco', 'monitoring_only')),
    schedule_on_minute INTEGER CHECK (schedule_on_minute BETWEEN 0 AND 1439),
    schedule_off_minute INTEGER CHECK (schedule_off_minute BETWEEN 0 AND 1439),
    schedule_output INTEGER NOT NULL DEFAULT 100 CHECK (schedule_output BETWEEN 1 AND 100),
    day_start_minute INTEGER NOT NULL DEFAULT 360 CHECK (day_start_minute BETWEEN 0 AND 1439),
    utc_offset_minutes INTEGER NOT NULL DEFAULT 0 CHECK (utc_offset_minutes BETWEEN -720 AND 840),
    max_on_minutes INTEGER CHECK (max_on_minutes BETWEEN 1 AND 1440),
    max_day_minutes INTEGER CHECK (max_day_minutes BETWEEN 1 AND 1440),
    min_dark_minutes INTEGER CHECK (min_dark_minutes BETWEEN 0 AND 1440),
    min_switch_seconds INTEGER NOT NULL DEFAULT 900 CHECK (min_switch_seconds BETWEEN 60 AND 86400),
    hysteresis_percent INTEGER NOT NULL DEFAULT 20 CHECK (hysteresis_percent BETWEEN 0 AND 100),
    adaptive_confirmed_at INTEGER,
    updated_at INTEGER NOT NULL,
    CHECK ((node_id IS NULL) = (actuator_id IS NULL)),
    CHECK (integration <> 'controlled' OR node_id IS NOT NULL)
);
CREATE UNIQUE INDEX uq_grow_light_channel ON grow_lights(node_id, actuator_id) WHERE node_id IS NOT NULL;
-- The sensors that see a lamp: light sensors and a power monitor. `on_delta`
-- is the lamp's calibrated contribution at full output in the sensor's unit,
-- from `off_reading` and `on_reading`. `ppfd_per_klux` is the owner's factor
-- for a lux sensor; without it lux is never turned into PPFD or DLI.
CREATE TABLE grow_light_sensors (
    equipment_id TEXT NOT NULL REFERENCES grow_lights(equipment_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    sensor_id TEXT NOT NULL,
    point TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('ppfd', 'illuminance', 'load_power')),
    off_reading REAL,
    on_reading REAL,
    on_delta REAL,
    calibrated_at INTEGER,
    ppfd_per_klux REAL CHECK (ppfd_per_klux IS NULL OR ppfd_per_klux > 0),
    PRIMARY KEY (equipment_id, node_id, sensor_id, point, kind)
) WITHOUT ROWID;
-- Every change of a commanded level (renewals are not changes) and why.
-- The history of a lamp, its statistics and the light bands on the charts.
CREATE TABLE light_switch_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id TEXT NOT NULL,
    actuator_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    level INTEGER NOT NULL CHECK (level BETWEEN 0 AND 100),
    source TEXT NOT NULL,
    reason TEXT
);
CREATE INDEX idx_light_switch_log ON light_switch_log(node_id, actuator_id, at);
-- The latest verification of each lamp and when it last warned.
CREATE TABLE grow_light_status (
    equipment_id TEXT PRIMARY KEY REFERENCES grow_lights(equipment_id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    verification_json TEXT NOT NULL,
    checked_at INTEGER NOT NULL,
    warned_at INTEGER
);
-- Light targets of one plant: a copy of the catalog's figures with their
-- sources, changed by the owner as they like. Nothing in the catalog writes
-- here after the copy, and Adaptive Eco uses only a row the owner confirmed.
CREATE TABLE plant_lighting (
    plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id) ON DELETE CASCADE,
    targets_json TEXT NOT NULL CHECK (json_type(targets_json) = 'object'),
    confidence TEXT NOT NULL CHECK (confidence IN ('source', 'group', 'owner')),
    sources_json TEXT NOT NULL DEFAULT '[]' CHECK (json_type(sources_json) = 'array'),
    confirmed_at INTEGER,
    updated_at INTEGER NOT NULL
);
-- Electricity price for the energy statistics, per kWh in `currency`.
CREATE TABLE energy_tariff (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    price_per_kwh REAL NOT NULL CHECK (price_per_kwh >= 0),
    currency TEXT NOT NULL CHECK (length(currency) BETWEEN 1 AND 8),
    updated_at INTEGER NOT NULL
);

-- Plant cameras (ADR-029, PRD 180). `provider` says how a picture is taken;
-- `endpoint` is a local address for a network camera, never a password: a
-- secret is named by `secret_ref`, a key in local/secrets. Pictures land in
-- `photos` like any other, on the Hub only. No video and no sound, ever.
CREATE TABLE cameras (
    camera_id TEXT PRIMARY KEY,
    equipment_id TEXT REFERENCES equipment(equipment_id) ON DELETE SET NULL,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
    provider TEXT NOT NULL CHECK (provider IN ('simulated', 'http_snapshot', 'usb', 'esp32_s3', 'camera_node')),
    endpoint TEXT,
    secret_ref TEXT,
    node_id TEXT,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    capture_minute INTEGER CHECK (capture_minute BETWEEN 0 AND 1439),
    utc_offset_minutes INTEGER NOT NULL DEFAULT 0 CHECK (utc_offset_minutes BETWEEN -720 AND 840),
    last_check_at INTEGER,
    last_check_ok INTEGER,
    last_error TEXT,
    last_capture_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    -- A Node camera (provider camera_node, PRD 200): its Component on the Node.
    component_id TEXT,
    -- Picture times as local minutes, JSON array, ascending; overrides
    -- capture_minute when set. Several a day are allowed, at least 10 min apart.
    capture_minutes TEXT,
    -- IANA zone, e.g. Europe/Berlin. When set it decides the UTC offset at
    -- each daylight-saving change; utc_offset_minutes is used otherwise.
    timezone TEXT,
    -- The camera/config version last sent and the one the Node reports.
    config_version INTEGER NOT NULL DEFAULT 0,
    applied_config_version INTEGER,
    -- UTC minutes last sent, to notice a daylight-saving change.
    published_schedule TEXT,
    settings_refused TEXT,
    frame_size TEXT,
    quality INTEGER CHECK (quality BETWEEN 4 AND 63),
    vflip INTEGER NOT NULL DEFAULT 0 CHECK (vflip IN (0, 1)),
    hmirror INTEGER NOT NULL DEFAULT 0 CHECK (hmirror IN (0, 1)),
    -- Ask for a grow light during a picture, through the light command and the
    -- Node's limits only. Off by default.
    light_for_picture INTEGER NOT NULL DEFAULT 0 CHECK (light_for_picture IN (0, 1))
);
CREATE UNIQUE INDEX idx_cameras_component ON cameras(node_id, component_id) WHERE component_id IS NOT NULL;
-- A Node camera's pictures from notice to storage (PRD 200). One row per
-- Capture ID for ever, so a repeated notice, a lost answer or a replayed
-- upload is recognised. The token itself is never stored: it is an HMAC of
-- the row's fields with the Hub's key, so a repeated notice gets the same one.
CREATE TABLE camera_captures (
    capture_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    camera_id TEXT NOT NULL REFERENCES cameras(camera_id) ON DELETE CASCADE,
    taken_at INTEGER NOT NULL,
    bytes INTEGER NOT NULL CHECK (bytes > 0),
    node_sha256 TEXT,
    stored_sha256 TEXT,
    trigger TEXT NOT NULL CHECK (trigger IN ('schedule', 'manual', 'retry')),
    lights_on TEXT,
    light TEXT,
    state TEXT NOT NULL CHECK (state IN ('granted', 'stored')),
    grant_expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    stored_at INTEGER
);
CREATE INDEX idx_camera_captures_node ON camera_captures(node_id, created_at);
-- Automatic checks of each stored camera picture (PRD 200 F-200-17).
CREATE TABLE photo_quality (
    photo_id TEXT PRIMARY KEY REFERENCES photos(photo_id) ON DELETE CASCADE,
    capture_id TEXT,
    mean_luma REAL NOT NULL,
    dark_fraction REAL NOT NULL,
    clipped_fraction REAL NOT NULL,
    sharpness REAL NOT NULL,
    view_change REAL,
    -- Comma list: dark, overexposed, blurred, view_changed.
    flags TEXT NOT NULL DEFAULT '',
    lights_on TEXT,
    light TEXT,
    -- 32x24 grey copy, to compare the view with the camera's first picture.
    signature BLOB
) WITHOUT ROWID;
-- Keys the Hub makes for itself. Never sent anywhere, never in an API answer.
CREATE TABLE hub_secrets (
    name TEXT PRIMARY KEY,
    value BLOB NOT NULL,
    created_at INTEGER NOT NULL
) WITHOUT ROWID;
-- Advisory plant reports from a vision provider (PRD 200 F-200-19). Advice,
-- never a diagnosis and never an action.
CREATE TABLE vision_reports (
    report_id TEXT PRIMARY KEY,
    plant_id TEXT NOT NULL REFERENCES plants(plant_id) ON DELETE CASCADE,
    day TEXT NOT NULL,
    provider TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    report TEXT NOT NULL,
    UNIQUE (plant_id, day, provider)
);
-- Which plants a camera sees and the part of its picture each takes, as
-- fractions 0-1 of width and height. A picture is cut to this region before it
-- is stored, which also keeps the rest of the room out of it.
CREATE TABLE camera_plants (
    camera_id TEXT NOT NULL REFERENCES cameras(camera_id) ON DELETE CASCADE,
    plant_id TEXT NOT NULL REFERENCES plants(plant_id) ON DELETE CASCADE,
    x REAL NOT NULL DEFAULT 0 CHECK (x BETWEEN 0 AND 1),
    y REAL NOT NULL DEFAULT 0 CHECK (y BETWEEN 0 AND 1),
    w REAL NOT NULL DEFAULT 1 CHECK (w > 0 AND w <= 1),
    h REAL NOT NULL DEFAULT 1 CHECK (h > 0 AND h <= 1),
    PRIMARY KEY (camera_id, plant_id),
    CHECK (x + w <= 1.000001 AND y + h <= 1.000001)
) WITHOUT ROWID;
-- How long pictures are kept and how much space they may take. Manual photos
-- are kept unless `retain_manual` is 0. `in_backup` 0 leaves photo bytes out
-- of a backup. `external_ai_allowed` stays 0 until the owner agrees; nothing
-- sends a picture to an outside service before that.
CREATE TABLE photo_settings (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    camera_retention_days INTEGER NOT NULL DEFAULT 365 CHECK (camera_retention_days BETWEEN 1 AND 3650),
    retain_manual INTEGER NOT NULL DEFAULT 1 CHECK (retain_manual IN (0, 1)),
    max_storage_mb INTEGER NOT NULL DEFAULT 2048 CHECK (max_storage_mb BETWEEN 16 AND 1048576),
    in_backup INTEGER NOT NULL DEFAULT 1 CHECK (in_backup IN (0, 1)),
    external_ai_allowed INTEGER NOT NULL DEFAULT 0 CHECK (external_ai_allowed IN (0, 1)),
    updated_at INTEGER NOT NULL,
    -- The master switch: 0 stops every scheduled and manual picture of every
    -- camera, sent to Node cameras as camera/config enabled=false.
    cameras_enabled INTEGER NOT NULL DEFAULT 1 CHECK (cameras_enabled IN (0, 1))
);
-- Where a plant stands, whether rain reaches it, and the gauge that tells
-- (PRD 190). Rain only ever postpones an automatic dose; the bounds below
-- are checked by the API and again by rhizo_domain::rain.
CREATE TABLE plant_rain (
    plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id) ON DELETE CASCADE,
    location TEXT NOT NULL DEFAULT 'indoor' CHECK (location IN ('indoor', 'outdoor', 'balcony_exposed', 'balcony_protected', 'greenhouse', 'custom')),
    location_note TEXT,
    receives_rain INTEGER NOT NULL DEFAULT 0 CHECK (receives_rain IN (0, 1)),
    gauge_node_id TEXT,
    gauge_sensor_id TEXT,
    gauge_point TEXT,
    rain_gap_minutes INTEGER NOT NULL DEFAULT 60 CHECK (rain_gap_minutes BETWEEN 10 AND 360),
    pause_after_minutes INTEGER NOT NULL DEFAULT 180 CHECK (pause_after_minutes BETWEEN 0 AND 1440),
    max_defer_minutes INTEGER NOT NULL DEFAULT 1440 CHECK (max_defer_minutes BETWEEN 60 AND 2880),
    min_tips INTEGER NOT NULL DEFAULT 2 CHECK (min_tips BETWEEN 1 AND 20),
    stale_minutes INTEGER NOT NULL DEFAULT 30 CHECK (stale_minutes BETWEEN 1 AND 240),
    -- Several tips faster than this between two readings are not rain.
    max_rate_mm_h INTEGER NOT NULL DEFAULT 150 CHECK (max_rate_mm_h BETWEEN 20 AND 500),
    -- When rain first postponed a pending automatic dose; cleared when the
    -- postponement ends with watering resumed or skipped.
    postponed_at INTEGER,
    updated_at INTEGER NOT NULL,
    CHECK ((gauge_node_id IS NULL) = (gauge_sensor_id IS NULL))
);
-- The state each gauge was last reported in, so rain events fire on change.
CREATE TABLE rain_gauge_state (
    node_id TEXT NOT NULL,
    sensor_id TEXT NOT NULL,
    state TEXT NOT NULL,
    episode_start INTEGER,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (node_id, sensor_id)
);
-- Signed Node firmware (ADR-026, M13-025, firmware.rs). The Hub checks the
-- signatures on import only to catch mistakes early; every Node checks again.
-- No private key is ever here. Old releases are pruned per board unless a Node
-- runs them or an update uses them.
CREATE TABLE firmware_releases (
    release_id TEXT PRIMARY KEY,
    board TEXT NOT NULL,
    chip TEXT NOT NULL,
    version TEXT NOT NULL,
    release INTEGER NOT NULL,
    security_epoch INTEGER NOT NULL,
    layout INTEGER NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT NOT NULL UNIQUE,
    experimental INTEGER NOT NULL DEFAULT 0,
    build_id TEXT,
    git_commit TEXT,
    built_at TEXT,
    notes TEXT,
    -- The manifest exactly as signed, and the signed file Nodes download.
    manifest_json TEXT NOT NULL,
    signed BLOB NOT NULL,
    -- Algorithm and key id of each signature, without the values.
    signatures_json TEXT NOT NULL,
    imported_at INTEGER NOT NULL,
    UNIQUE (board, release)
);
CREATE TABLE firmware_images (
    release_id TEXT PRIMARY KEY REFERENCES firmware_releases(release_id) ON DELETE CASCADE,
    image BLOB NOT NULL
) WITHOUT ROWID;
-- One row per update or rollback command: the history and the current state,
-- which the Node reports in its retained status. 50 rows per Node are kept.
CREATE TABLE firmware_updates (
    command_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    action TEXT NOT NULL,
    release_id TEXT,
    target_version TEXT,
    target_release INTEGER,
    from_version TEXT,
    state TEXT NOT NULL,
    bytes_done INTEGER,
    bytes_total INTEGER,
    reason TEXT,
    requested_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    download_until INTEGER,
    updated_at INTEGER NOT NULL,
    finished_at INTEGER,
    source TEXT
);
CREATE INDEX idx_firmware_updates_node ON firmware_updates(node_id, requested_at DESC);
-- The newest diagnostics answer of each Node, replaced by the next (protocol §5.17).
CREATE TABLE node_diagnostics (
    node_id TEXT PRIMARY KEY,
    received_at INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
-- Nodes the owner marked as experimental: only they take experimental releases.
CREATE TABLE node_roles (
    node_id TEXT PRIMARY KEY,
    experimental INTEGER NOT NULL DEFAULT 0
);
-- What happened to the Component setup of a Node, oldest first (M13-057):
-- saved, sent, applied, rejected, failed, restored, discarded, replaced. A plan
-- of any row can be restored as the wanted setup; nothing is sent by that.
CREATE TABLE node_config_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    event TEXT NOT NULL,
    revision INTEGER,
    config_version INTEGER,
    plan_json TEXT CHECK (plan_json IS NULL OR json_type(plan_json) = 'object'),
    detail TEXT
);
CREATE INDEX idx_node_config_history ON node_config_history(node_id, id);
-- Every configuration version the Hub committed for a Node, with its exact
-- payload (MOD-11): a version names one payload, never another. Its `state`
-- follows the lifecycle of `crates/hub/src/control/lifecycle.rs`:
--   pending    committed, not yet handed to the MQTT client
--   enqueued   the client queue took it (no broker acknowledgement is tracked)
--   applied    the Node reported it applied this version (trigger below)
--   rejected   the Node refused it; `rejection` is its reason (trigger below)
--   superseded withdrawn by the Hub before the Node applied it (a discarded
--              hardware plan); never published again
-- `attempts` and `next_attempt_at` drive the bounded retry of a version that
-- could not be enqueued or was refused for now. `kind` is `change` (a partial
-- change from the stored intent), `full` (a person's complete configuration)
-- or `stop` (the minimal pump-off message); `plan_revision` the hardware plan
-- whose block it introduced. `ever_applied` is 1 once the Node reported it
-- applied this version, and stays 1 whatever the state does afterwards: a
-- version a Node lost (reflashed, reprovisioned) is put back as a new try,
-- `pending` again, so a refusal or a failed hand-over shows, while this keeps
-- the evidence that the Node held it once (seventh review P1-01).
CREATE TABLE node_config_versions (
    node_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK (version > 0),
    payload_json TEXT NOT NULL CHECK (json_type(payload_json) = 'object'),
    peripherals INTEGER NOT NULL CHECK (peripherals IN (0, 1)),
    kind TEXT NOT NULL CHECK (kind IN ('change', 'full', 'stop')),
    state TEXT NOT NULL CHECK (state IN ('pending', 'enqueued', 'applied', 'rejected', 'superseded')),
    rejection TEXT,
    plan_revision INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at INTEGER,
    ever_applied INTEGER NOT NULL DEFAULT 0 CHECK (ever_applied IN (0, 1)),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (node_id, version)
);
-- The refusal a Node reports is kept on the version it refused, and a changed
-- reason replaces the stored one. The Hub moves a version to `enqueued` only
-- from `pending`, so a refusal that arrives while it publishes stands.
CREATE TRIGGER nodes_config_rejected AFTER UPDATE OF status_json ON nodes
WHEN json_extract(NEW.status_json, '$.config_rejected.config_version') IS NOT NULL
BEGIN
    UPDATE node_config_versions
    SET state = 'rejected', rejection = json_extract(NEW.status_json, '$.config_rejected.reason')
    WHERE node_id = NEW.node_id
      AND version = json_extract(NEW.status_json, '$.config_rejected.config_version')
      AND (state IN ('pending', 'enqueued')
           OR (state = 'rejected'
               AND rejection IS NOT json_extract(NEW.status_json, '$.config_rejected.reason')));
END;
-- The version a Node reports it applied is `applied`, also after a refusal
-- for now: the Node took it later.
CREATE TRIGGER nodes_config_applied AFTER UPDATE OF applied_config_version ON nodes
WHEN NEW.applied_config_version IS NOT NULL
BEGIN
    UPDATE node_config_versions SET state = 'applied', rejection = NULL, ever_applied = 1
    WHERE node_id = NEW.node_id AND version = NEW.applied_config_version AND state <> 'applied';
END;
-- A Node that applied a version carrying a peripherals block has that block.
CREATE TRIGGER nodes_peripherals_confirmed AFTER UPDATE OF applied_config_version ON nodes
WHEN NEW.applied_config_version IS NOT NULL
 AND EXISTS (SELECT 1 FROM node_config_versions v WHERE v.node_id = NEW.node_id AND v.version = NEW.applied_config_version AND v.peripherals = 1)
BEGIN
    UPDATE nodes SET peripherals_confirmed_version = NEW.applied_config_version
    WHERE node_id = NEW.node_id AND coalesce(peripherals_confirmed_version, 0) < NEW.applied_config_version;
END;
-- Where a Node is and what it is for, and Nodes registered by hand before their
-- first connection (`expected` 1 until a status arrives). Names stay in `nodes`.
CREATE TABLE node_setup (
    node_id TEXT PRIMARY KEY,
    location TEXT,
    role TEXT CHECK (role IS NULL OR role IN ('watering', 'monitoring', 'lighting', 'camera', 'mixed')),
    notes TEXT,
    board TEXT,
    name TEXT,
    expected INTEGER NOT NULL DEFAULT 0 CHECK (expected IN (0, 1)),
    setup_done_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
-- Calibrations of one physical Component (M13-057). `unit` names the piece:
-- a replacement starts a new unit, and a calibration of another unit is never
-- used for it. `source` 'simulated' comes from a Node that says it is the
-- simulator and is never shown as a calibration of real hardware.
CREATE TABLE component_calibrations (
    calibration_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    component_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('pump_rate', 'soil_reference', 'scale_factor')),
    model TEXT,
    unit INTEGER NOT NULL DEFAULT 1,
    source TEXT NOT NULL CHECK (source IN ('real', 'simulated')),
    state TEXT NOT NULL CHECK (state IN ('draft', 'accepted', 'discarded')),
    -- A run series (array), or the zero and reference steps of a scale (object).
    samples_json TEXT NOT NULL DEFAULT '[]' CHECK (json_type(samples_json) IN ('array', 'object')),
    result_json TEXT CHECK (result_json IS NULL OR json_type(result_json) = 'object'),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_component_calibrations ON component_calibrations(node_id, component_id, created_at);
-- One draft scale calibration per physical unit: two requests that both find
-- none cannot both create one.
CREATE UNIQUE INDEX idx_one_scale_draft ON component_calibrations(node_id, component_id, unit)
WHERE kind = 'scale_factor' AND state = 'draft';
-- Which physical piece a Component is: the number goes up at each replacement.
CREATE TABLE component_units (
    node_id TEXT NOT NULL,
    component_id TEXT NOT NULL,
    unit INTEGER NOT NULL DEFAULT 1,
    model TEXT,
    replaced_at INTEGER,
    note TEXT,
    PRIMARY KEY (node_id, component_id)
);

-- ADR-034. Only new facts need storage. Domain records remain authoritative.
CREATE TABLE bench_cursors (
    installation TEXT PRIMARY KEY,
    cursor INTEGER NOT NULL CHECK(cursor >= 0)
);

CREATE TABLE observer_events (
    id TEXT PRIMARY KEY, kind TEXT NOT NULL, severity TEXT NOT NULL,
    occurred_at INTEGER NOT NULL, received_at INTEGER NOT NULL, source TEXT NOT NULL,
    node_id TEXT, plant_id TEXT, component_id TEXT, correlation_id TEXT,
    data TEXT NOT NULL, simulated INTEGER NOT NULL
);
CREATE INDEX observer_time ON observer_events(occurred_at DESC,id DESC);
CREATE INDEX observer_related ON observer_events(correlation_id,occurred_at);
CREATE INDEX observer_object ON observer_events(node_id,component_id,occurred_at);
CREATE TABLE alert_episodes (
    id TEXT PRIMARY KEY, problem TEXT NOT NULL, kind TEXT NOT NULL, severity TEXT NOT NULL,
    node_id TEXT, plant_id TEXT, component_id TEXT, metric TEXT, simulated INTEGER NOT NULL,
    first_at INTEGER NOT NULL, last_at INTEGER NOT NULL, occurrences INTEGER NOT NULL DEFAULT 1,
    due INTEGER NOT NULL, opened INTEGER, acknowledged INTEGER, resolved INTEGER,
    reminded INTEGER, reminders INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX one_problem ON alert_episodes(problem) WHERE resolved IS NULL;
CREATE INDEX episode_time ON alert_episodes(resolved,first_at);
CREATE TABLE notification_settings (id INTEGER PRIMARY KEY CHECK(id=1), settings TEXT NOT NULL, cursor INTEGER NOT NULL DEFAULT 0);
INSERT INTO notification_settings(id,settings) VALUES(1,'{}');
CREATE TABLE notifications (
    id INTEGER PRIMARY KEY AUTOINCREMENT, episode TEXT, kind TEXT NOT NULL,
    object TEXT NOT NULL, stage TEXT NOT NULL, severity TEXT NOT NULL, created INTEGER NOT NULL,
    channel TEXT NOT NULL, recipient TEXT NOT NULL, status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0, due INTEGER NOT NULL, seen INTEGER
);
CREATE INDEX notification_due ON notifications(channel,status,due);
CREATE INDEX notification_history ON notifications(channel,id);
CREATE TABLE notification_log (id INTEGER PRIMARY KEY, delivery INTEGER NOT NULL, at INTEGER NOT NULL, outcome TEXT NOT NULL);
CREATE INDEX attempts_by_delivery ON notification_log(delivery);
CREATE INDEX journal_settled_time ON commands(settled_at);
CREATE INDEX journal_light_time ON light_switch_log(at);
CREATE INDEX journal_node_time ON node_events(occurred_at);
CREATE INDEX journal_plant_time ON plant_events(occurred_at);
CREATE INDEX journal_config_time ON node_config_history(at);
CREATE INDEX journal_command_time ON commands(issued_at);
CREATE INDEX journal_watering_time ON watering_events(started_at);
CREATE VIEW event_journal(id,kind,severity,occurred_at,received_at,source,node_id,plant_id,component_id,correlation_id,data,simulated) AS
SELECT * FROM observer_events
UNION ALL SELECT 'n:'||event_id,CASE WHEN kind LIKE 'node.%' THEN kind WHEN kind='node_registered' THEN 'node.registered' ELSE 'node.'||kind END,severity,occurred_at,coalesce(received_at,occurred_at),origin,node_id,NULL,NULL,boot_id,'{}',NULL FROM node_events
UNION ALL SELECT 'p:'||event_id,'plant.'||kind,severity,occurred_at,occurred_at,'hub',NULL,plant_id,NULL,NULL,'{}',NULL FROM plant_events
UNION ALL SELECT 'c:'||id,'config.'||event,CASE WHEN event IN ('failed','rejected') THEN 'warning' ELSE 'info' END,at,at,'hub',node_id,NULL,CASE WHEN event='replaced' THEN detail END,node_id||':'||config_version,json_object('revision',revision,'version',config_version,'reason',CASE WHEN event IN ('failed','rejected') AND detail IN ('resources','watering','pump_limit','node_kept_previous','no_answer','invalid_config') THEN detail END),NULL FROM node_config_history
UNION ALL SELECT 'l:'||id,'lighting.command','info',at,at,'hub',node_id,NULL,actuator_id,NULL,json_object('commanded_percent',level),NULL FROM light_switch_log
UNION ALL SELECT 'q:'||command_id,'command.request','info',issued_at,issued_at,'hub',node_id,plant_id,NULL,command_id,json_object('action',kind,'mode',mode,'requested_ml',requested_ml),NULL FROM commands
UNION ALL SELECT 'u:'||annotation_id,'annotation.'||event_type,'info',started_at,created_at,origin,node_id,plant_id,sensor_id,annotation_id,json_object('verification',verification,'volume_ml',volume_ml),NULL FROM annotations WHERE deleted_at IS NULL
UNION ALL SELECT 's:'||command_id,'command.'||status,CASE WHEN status='completed' THEN 'info' ELSE 'warning' END,settled_at,settled_at,'hub',node_id,plant_id,NULL,command_id,json_object('action',kind,'mode',mode,'reason',CASE WHEN reason IN ('clock_unsynced','expired','malformed_command','leak_detected','leak_unknown','tank_unknown','tank_low','pump_unavailable','over_daily_max','result_ledger_full','cooldown_active','updating','no_delivery','interrupted','unanswered','unknown') THEN reason END),NULL FROM commands WHERE settled_at IS NOT NULL
UNION ALL SELECT 'w:'||watering_event_id,'watering.'||status,CASE WHEN status='completed' THEN 'info' ELSE 'warning' END,started_at,coalesce(completed_at,started_at),origin,node_id,plant_id,NULL,command_id,json_object('mode',mode,'requested_ml',requested_ml,'reported_ml',delivered_ml,'completed_at',completed_at),NULL FROM watering_events
UNION ALL SELECT 'r:'||release_id,'ota.published','info',imported_at,imported_at,'user',NULL,NULL,NULL,release_id,json_object('version',version),0 FROM firmware_releases
UNION ALL SELECT 'o:'||command_id,'ota.request','info',requested_at,requested_at,'hub',node_id,NULL,NULL,command_id,json_object('action',action,'version',target_version),NULL FROM firmware_updates
UNION ALL SELECT 'f:'||command_id,'ota.'||state,CASE WHEN state IN ('failed','refused','expired','publish_failed','unknown') OR (state='rolled_back' AND action!='rollback') THEN 'warning' ELSE 'info' END,finished_at,finished_at,'hub',node_id,NULL,NULL,command_id,'{}',NULL FROM firmware_updates WHERE finished_at IS NOT NULL
UNION ALL SELECT 'a:'||calibration_id,'calibration.started','info',created_at,created_at,'user',node_id,NULL,component_id,calibration_id,json_object('unit',unit,'method',kind),source='simulated' FROM component_calibrations
UNION ALL SELECT 'b:'||calibration_id,'calibration.'||state,'info',updated_at,updated_at,'user',node_id,NULL,component_id,calibration_id,json_object('unit',unit),source='simulated' FROM component_calibrations WHERE state!='draft';

CREATE TABLE observer_streams (stream TEXT PRIMARY KEY, at INTEGER NOT NULL, sample INTEGER NOT NULL);
CREATE VIEW observer_nodes AS SELECT node_id,coalesce(json_extract(status_json,'$.hardware.simulated'),0) AS simulated FROM nodes;
CREATE VIEW observer_plants AS SELECT plant_id,max(simulated) simulated FROM
 (SELECT plant_id,node_id FROM sensor_bindings UNION SELECT plant_id,node_id FROM actuator_bindings)
 JOIN observer_nodes USING(node_id) GROUP BY plant_id;

-- ADR-034. Narrow, ordered work items for projections that can change twice
-- between observer passes. No raw payload, sample, secret or network call.
CREATE TABLE observer_changes(
    seq INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, node_id TEXT,
    plant_id TEXT, component_id TEXT, at INTEGER NOT NULL, value INTEGER NOT NULL,
    simulated INTEGER NOT NULL, reference TEXT
);
CREATE TRIGGER observe_latch AFTER INSERT ON plant_events
WHEN NEW.kind IN ('lockout_set','lockout_cleared') AND json_valid(NEW.detail_json)
BEGIN
    INSERT INTO observer_changes(kind,plant_id,component_id,at,value,simulated,reference)
    SELECT 'safety.lockout',NEW.plant_id,coalesce(json_extract(NEW.detail_json,'$.reason'),json_extract(NEW.detail_json,'$.cleared_reason')),NEW.occurred_at,NEW.kind='lockout_set',
    coalesce((SELECT simulated FROM observer_plants WHERE plant_id=NEW.plant_id),0),NEW.event_id;
END;
CREATE TRIGGER observe_stop AFTER UPDATE OF status ON audit_log
WHEN NEW.method='POST' AND NEW.path GLOB '/api/v1/nodes/*/pump/stop' AND OLD.status IS NULL AND NEW.status IN (202,500,503)
BEGIN
    INSERT INTO observer_changes(kind,node_id,at,value,simulated,reference)
    SELECT 'pump.stop_requested',node_id,NEW.at,NEW.status,simulated,NEW.id FROM observer_nodes
    WHERE NEW.path='/api/v1/nodes/'||node_id||'/pump/stop';
END;
CREATE TRIGGER observe_command AFTER UPDATE OF settled_at ON commands
WHEN NEW.settled_at IS NOT NULL AND OLD.settled_at IS NULL AND NEW.kind='water'
BEGIN
    INSERT INTO observer_changes(kind,node_id,plant_id,at,value,simulated,reference)
    SELECT 'watering.failure',node_id,NEW.plant_id,NEW.settled_at,NEW.status!='completed',simulated,NEW.command_id
    FROM observer_nodes WHERE node_id=NEW.node_id AND NEW.status IN ('completed','failed','interrupted');
END;
CREATE TRIGGER observe_update AFTER UPDATE OF state ON firmware_updates
WHEN NEW.state!=OLD.state AND NEW.state IN ('failed','rolled_back','refused','publish_failed','confirmed','completed')
BEGIN
    INSERT INTO observer_changes(kind,node_id,at,value,simulated,reference)
    -- A rollback that was asked for and happened is a success; an update
    -- that came back by itself is not.
    SELECT 'ota.failure',node_id,NEW.updated_at,
        NEW.state NOT IN ('confirmed','completed') AND NOT (NEW.action='rollback' AND NEW.state='rolled_back'),
        simulated,NEW.command_id
    FROM observer_nodes WHERE node_id=NEW.node_id AND NOT EXISTS(
        SELECT 1 FROM firmware_updates newer WHERE newer.node_id=NEW.node_id AND newer.requested_at>NEW.requested_at);
END;
CREATE TRIGGER observe_config AFTER INSERT ON node_config_history
WHEN NEW.event IN ('failed','rejected','applied')
BEGIN
    INSERT INTO observer_changes(kind,node_id,at,value,simulated,reference)
    SELECT 'config.failure',node_id,NEW.at,NEW.event!='applied',simulated,NEW.id FROM observer_nodes
    WHERE node_id=NEW.node_id AND NOT EXISTS(SELECT 1 FROM node_config_history WHERE node_id=NEW.node_id AND config_version>NEW.config_version);
END;
CREATE TRIGGER observe_pump AFTER INSERT ON actuator_states
WHEN NEW.kind='irrigation_pump' AND json_valid(NEW.state_json) AND json_type(NEW.state_json,'$.faulted') IN ('true','false')
BEGIN
    INSERT INTO observer_changes(kind,node_id,component_id,at,value,simulated,reference)
    SELECT 'pump.fault',node_id,NEW.actuator_id,NEW.received_at,json_extract(NEW.state_json,'$.faulted'),simulated,NEW.message_id
    FROM observer_nodes WHERE node_id=NEW.node_id AND NEW.boot_id=(SELECT boot_id FROM nodes WHERE node_id=NEW.node_id)
    AND NEW.sequence IS NOT NULL AND NOT EXISTS(SELECT 1 FROM actuator_states WHERE node_id=NEW.node_id AND actuator_id=NEW.actuator_id AND boot_id=NEW.boot_id AND sequence>NEW.sequence);
END;
CREATE TRIGGER observe_watchdog AFTER UPDATE OF status_json ON nodes
WHEN NEW.status_json IS NOT OLD.status_json AND json_valid(NEW.status_json)
AND json_extract(NEW.status_json,'$.power.wake_reason') IS NOT NULL
AND (NEW.boot_id IS NOT OLD.boot_id OR OLD.status_json IS NULL)
BEGIN
    INSERT INTO observer_changes(kind,node_id,at,value,simulated,reference)
    SELECT 'node.watchdog',node_id,NEW.status_received_at,json_extract(NEW.status_json,'$.power.wake_reason')='watchdog',simulated,NEW.boot_id
    FROM observer_nodes WHERE node_id=NEW.node_id AND NEW.status_received_at IS NOT NULL
    AND json_extract(NEW.status_json,'$.power.wake_reason') IN ('watchdog','timer','cold_boot','external');
END;
CREATE TABLE observer_exports(seq INTEGER PRIMARY KEY AUTOINCREMENT,event_id TEXT NOT NULL UNIQUE);
-- Bench Wiring records stay on this computer, and so does the problem of an
-- unprocessed bench record (component `bench:<kind>`), which the Hub raises.
CREATE TRIGGER export_observer AFTER INSERT ON observer_events
WHEN NEW.simulated=0 AND NEW.source!='bench' AND coalesce(NEW.component_id,'') NOT LIKE 'bench:%' AND (SELECT enabled FROM cloud_sync_settings WHERE singleton=1)=1
BEGIN
    INSERT INTO observer_exports(event_id) VALUES(NEW.id);
END;
CREATE TABLE observer_escalations(episode TEXT PRIMARY KEY, at INTEGER NOT NULL);
CREATE INDEX observer_samples ON measurements(node_id,origin,received_at DESC);

-- A v1 command.result may explicitly name an interruption. Neither clamping
-- nor loss of communication proves a protective cut.
CREATE TRIGGER observe_cut AFTER INSERT ON command_results
WHEN json_valid(NEW.result_json) AND json_extract(NEW.result_json,'$.status') IN ('failed','interrupted')
AND json_extract(NEW.result_json,'$.detail') IN ('pump.timer','pump.supply_cut')
BEGIN
    INSERT INTO observer_changes(kind,node_id,plant_id,at,value,simulated,reference)
    SELECT json_extract(NEW.result_json,'$.detail'),c.node_id,c.plant_id,NEW.received_at,1,n.simulated,NEW.command_id
    FROM commands c JOIN observer_nodes n USING(node_id) WHERE c.command_id=NEW.command_id AND c.node_id=NEW.node_id AND c.kind='water';
END;
CREATE TABLE observer_diagnostics(node_id TEXT PRIMARY KEY,at INTEGER NOT NULL,boot TEXT NOT NULL,counters TEXT NOT NULL);
CREATE TRIGGER observer_delivery AFTER UPDATE OF status ON notifications
WHEN NEW.channel!='ui' AND NEW.stage!='test' AND NEW.status='sent' AND NEW.status!=OLD.status
BEGIN
    INSERT OR IGNORE INTO observer_events
    SELECT 'delivery-status:'||NEW.id,'notification.'||NEW.status,'info',l.at,l.at,'hub',
        node_id,plant_id,component_id,NEW.episode,json_object('channel',NEW.channel,'attempts',NEW.attempts,'stage',NEW.stage),simulated
        FROM alert_episodes JOIN notification_log l ON l.delivery=NEW.id WHERE alert_episodes.id=NEW.episode ORDER BY l.id DESC LIMIT 1;
END;

CREATE TRIGGER observe_rejection AFTER UPDATE OF status ON audit_log
WHEN NEW.method='POST' AND OLD.status IS NULL AND NEW.status IN (400,409,422,423) AND NEW.path GLOB '/api/v1/plants/*/water'
BEGIN
    INSERT OR IGNORE INTO observer_events
    SELECT 'refused:'||NEW.id,'watering.rejected','warning',NEW.at,NEW.at,'user',NULL,p.plant_id,NULL,NULL,
        json_object('http_status',NEW.status),coalesce(simulated,0)
    FROM plants p LEFT JOIN observer_plants USING(plant_id) WHERE NEW.path='/api/v1/plants/'||p.plant_id||'/water';
END;

-- ADR-034. Records the observer could not process: an unknown queued change
-- or a refused Bench Wiring entry. Kept with reason and time, retried or
-- dismissed by the owner; an open one is an observer.unprocessed problem.
CREATE TABLE observer_rejects (
    id INTEGER PRIMARY KEY AUTOINCREMENT, source TEXT NOT NULL, reference TEXT NOT NULL,
    kind TEXT NOT NULL, reason TEXT NOT NULL, detected_at INTEGER NOT NULL,
    record TEXT NOT NULL, truncated INTEGER NOT NULL DEFAULT 0, safety INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'parked' CHECK (state IN ('parked','retried','dismissed')),
    handled_at INTEGER, UNIQUE (source, reference)
);
-- Home Assistant discovery entities this Hub published, so that one no longer
-- backed by hardware is removed again, also after a restart.
CREATE TABLE ha_entities (unique_id TEXT PRIMARY KEY, topic TEXT NOT NULL, config TEXT NOT NULL);

-- M16 scales (ADR-020, PRD 160). A NAU7802 Node reports raw counts; grams,
-- tare and calibration are the Hub's, bound to the physical unit. Role and
-- the reservoir or plant settings of one scale.
CREATE TABLE scale_settings (
    node_id TEXT NOT NULL, component_id TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'generic' CHECK (role IN ('reservoir','plant','calibration','dose','generic')),
    plant_id TEXT, container_g REAL, capacity_g REAL,
    density REAL NOT NULL DEFAULT 1.0 CHECK (density > 0.5 AND density < 2.0),
    low_water_g REAL, stability_g REAL NOT NULL DEFAULT 2.0 CHECK (stability_g > 0),
    tare_g REAL, tare_unit INTEGER, tared_at INTEGER,
    last_stable_g REAL, last_stable_at INTEGER,
    -- The load cell on the measuring module (a catalog key), its rated load
    -- when the owner gives one, and the platform's own mass, which the cell
    -- carries but the zero removes.
    load_cell TEXT, rated_g REAL CHECK (rated_g IS NULL OR rated_g > 0), platform_g REAL CHECK (platform_g IS NULL OR platform_g >= 0),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (node_id, component_id)
);
-- What a scale says about one dose: diagnostic, never a control input.
CREATE TABLE dose_checks (
    command_id TEXT NOT NULL, node_id TEXT NOT NULL, component_id TEXT NOT NULL,
    role TEXT NOT NULL, outcome TEXT NOT NULL CHECK (outcome IN ('confirmed','not_detected','inconclusive','unavailable')),
    requested_ml REAL, estimated_ml REAL, measured_g REAL, measured_ml REAL, min_detectable_g REAL,
    mismatch INTEGER NOT NULL DEFAULT 0, reason TEXT, checked_at INTEGER NOT NULL,
    PRIMARY KEY (command_id, component_id)
);
CREATE INDEX idx_dose_checks_node ON dose_checks(node_id, checked_at);
-- Power profile, power source and maintenance of one Node (PRD 210, ADR-035).
-- A Node without a row keeps the configuration it has: nothing is published
-- for it until the owner chooses a profile. `settings` and `source` are the
-- JSON of rhizo_domain::energy::{Settings, Source}, validated by the API.
-- `profile` is an id of rhizo_domain::energy::PRESETS, admitted by the API;
-- no list here, so a new preset is one domain row (MOD-06).
-- Maintenance is requested, starts when the Node is next seen connected and
-- ends at started + minutes, or when the request expires unanswered.
CREATE TABLE node_power (
    node_id TEXT PRIMARY KEY,
    profile TEXT NOT NULL CHECK (profile <> ''),
    settings TEXT NOT NULL,
    source TEXT,
    energy_state TEXT NOT NULL DEFAULT 'unknown' CHECK (energy_state IN ('unknown', 'normal', 'energy_saving', 'low', 'critical', 'recovery')),
    applied_interval_seconds INTEGER,
    adaptive_changed_at INTEGER,
    maintenance_requested_at INTEGER,
    maintenance_minutes INTEGER CHECK (maintenance_minutes IS NULL OR maintenance_minutes BETWEEN 5 AND 240),
    maintenance_started_at INTEGER,
    maintenance_expires_at INTEGER,
    updated_at INTEGER NOT NULL
);
