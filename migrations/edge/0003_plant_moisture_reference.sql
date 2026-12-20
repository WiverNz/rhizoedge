-- Raw readings that define a plant's relative moisture index (M10-006).
--
-- They belong to one probe in one pot, so the row names the bound stream. A
-- different control binding does not match it and the index is off. Either
-- reading may be missing until it has been recorded.
CREATE TABLE plant_moisture_reference (
    plant_id TEXT PRIMARY KEY REFERENCES plants(plant_id),
    device_id TEXT NOT NULL,
    sensor_id TEXT NOT NULL,
    point TEXT NOT NULL,
    dry_raw REAL,
    dry_at INTEGER,
    wet_raw REAL,
    wet_at INTEGER
);
