CREATE TABLE hub_instances (
    hub_id TEXT PRIMARY KEY,
    display_name TEXT,
    first_seen_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE synced_events (
    id BIGSERIAL PRIMARY KEY,
    hub_id TEXT NOT NULL REFERENCES hub_instances(hub_id),
    event_id UUID NOT NULL,
    kind TEXT NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    node_id TEXT,
    plant_id TEXT,
    payload JSONB NOT NULL,
    CONSTRAINT uq_synced_events UNIQUE (hub_id, event_id)
);
CREATE INDEX idx_synced_kind_time ON synced_events(hub_id, kind, occurred_at DESC);

CREATE TABLE nodes (
    hub_id TEXT NOT NULL REFERENCES hub_instances(hub_id),
    node_id TEXT NOT NULL,
    name TEXT,
    firmware_version TEXT,
    status TEXT,
    last_seen_at TIMESTAMPTZ,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    PRIMARY KEY(hub_id, node_id)
);
CREATE TABLE plants (
    hub_id TEXT NOT NULL REFERENCES hub_instances(hub_id),
    plant_id TEXT NOT NULL,
    name TEXT,
    species TEXT,
    bindings_json JSONB,
    policies_json JSONB,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    updated_at TIMESTAMPTZ,
    PRIMARY KEY(hub_id, plant_id)
);
CREATE TABLE measurements (
    hub_id TEXT NOT NULL REFERENCES hub_instances(hub_id),
    node_id TEXT NOT NULL,
    point TEXT NOT NULL DEFAULT 'default',
    kind TEXT NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL,
    value_num DOUBLE PRECISION,
    value_bool BOOLEAN,
    unit TEXT NOT NULL,
    quality TEXT NOT NULL,
    sensor_id TEXT,
    calibration_ref TEXT,
    batch_id UUID,
    origin TEXT NOT NULL DEFAULT 'live',
    plant_id TEXT,
    PRIMARY KEY(hub_id, node_id, point, kind, occurred_at)
);
CREATE INDEX idx_cloud_meas_batch ON measurements(hub_id, batch_id);
CREATE INDEX idx_cloud_meas_plant_time ON measurements(hub_id, plant_id, occurred_at DESC);
CREATE TABLE watering_events (
    hub_id TEXT NOT NULL REFERENCES hub_instances(hub_id),
    watering_event_id UUID NOT NULL,
    plant_id TEXT NOT NULL,
    mode TEXT NOT NULL,
    origin TEXT NOT NULL DEFAULT 'hub_command',
    started_at TIMESTAMPTZ NOT NULL,
    completed_at TIMESTAMPTZ,
    requested_ml DOUBLE PRECISION,
    delivered_ml DOUBLE PRECISION,
    status TEXT NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    PRIMARY KEY(hub_id, watering_event_id)
);
CREATE INDEX idx_cloud_watering_plant_time ON watering_events(hub_id, plant_id, started_at DESC);
CREATE TABLE node_events (
    hub_id TEXT NOT NULL REFERENCES hub_instances(hub_id),
    event_id UUID NOT NULL,
    node_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    detail JSONB,
    occurred_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY(hub_id, event_id)
);

-- Photos of plants from the Hubs (PRD 132). One row per photo; a deletion
-- keeps the row as a tombstone without the bytes, so a late upload of a
-- deleted photo cannot bring it back.
CREATE TABLE plant_photos (
    hub_id TEXT NOT NULL REFERENCES hub_instances(hub_id),
    photo_id TEXT NOT NULL,
    plant_id TEXT,
    sha256 TEXT,
    taken_at TIMESTAMPTZ,
    width INTEGER,
    height INTEGER,
    size_bytes INTEGER,
    bytes BYTEA,
    uploaded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ,
    PRIMARY KEY (hub_id, photo_id),
    CHECK ((deleted_at IS NULL) = (bytes IS NOT NULL))
);
CREATE INDEX idx_plant_photos_plant ON plant_photos(hub_id, plant_id, taken_at DESC);
