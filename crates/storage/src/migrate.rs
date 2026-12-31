use crate::{HubDb, StorageError};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/hub");

/// Applies the embedded migrations, backing the database up first.
///
/// The backup fires whenever `applied < target` and the database file is
/// present and non-empty. **That includes a fresh create**: `HubDb::connect`
/// sets `journal_mode = WAL`, which writes the 4 KiB header before this
/// function runs, so a brand-new database is non-empty and gets a 4 KiB backup
/// of nothing. Harmless - it is overwritten by the next real one - but it is
/// what happens, and
/// [`tests::a_fresh_file_database_is_backed_up_before_its_first_migration`]
/// holds that to be true so the next reader does not have to guess.
///
/// The queries here are deliberately *not* compile-time checked (M3-004). They
/// read `sqlite_master` and `_sqlx_migrations` - the migrator's own bookkeeping
/// table, which does not exist on a fresh database and is created by the very
/// call this function is about to make. A macro would have to describe a table
/// whose existence is the question being asked. They reference no application
/// table, so no schema change can invalidate them, and
/// [`tests::fresh_and_idempotent`] plus every integration test that opens a
/// database exercises this path on each run.
pub(crate) async fn run(db: &HubDb) -> Result<(), StorageError> {
    let migration_table_exists: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations'",
    )
    .fetch_one(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?;
    let applied = if migration_table_exists == 0 {
        0
    } else {
        sqlx::query_scalar::<_, i64>(
            "SELECT coalesce(max(version),0) FROM _sqlx_migrations WHERE success=1",
        )
        .fetch_one(db.pool())
        .await
        .map_err(StorageError::from_sqlx)?
    };
    let target = MIGRATOR.iter().map(|m| m.version).max().unwrap_or(0);
    if applied < target
        && let Some(path) = db
            .path()
            .filter(|p| p.exists() && p.metadata().is_ok_and(|m| m.len() > 0))
    {
        sqlx::query("PRAGMA wal_checkpoint(FULL)")
            .execute(db.pool())
            .await
            .map_err(StorageError::from_sqlx)?;
        std::fs::copy(path, path.with_extension("sqlite.pre-migration.bak"))
            .map_err(|e| StorageError::Migration(e.to_string()))?;
    }
    MIGRATOR
        .run(db.pool())
        .await
        .map_err(|e| StorageError::Migration(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn fresh_and_idempotent() {
        let db = HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        db.migrate().await.unwrap();
        let tables: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='measurements'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(tables, 1);
    }

    /// The pre-migration backup on a **fresh** file database.
    ///
    /// Written because the obvious assumption - "a fresh database is absent or
    /// empty, so the backup is skipped" - is wrong, and was stated as fact in
    /// this file and in ADR-004 until this test was written.
    /// `HubDb::connect` applies `journal_mode = WAL`, and switching journal
    /// mode writes the SQLite header, so by the time [`run`] looks the file
    /// exists and is 4 KiB.
    ///
    /// The behaviour is left alone: a 4 KiB copy of an empty database on first
    /// start is harmless, and tightening the condition risks skipping a backup
    /// that matters. This test exists to keep the *documentation* honest, and
    /// will fail if the pragmas or the backup condition change - at which point
    /// the comments above need revisiting too.
    #[tokio::test]
    async fn a_fresh_file_database_is_backed_up_before_its_first_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.sqlite");

        let db = HubDb::connect(&path).await.unwrap();
        assert!(path.exists(), "connect creates the file");
        assert!(
            std::fs::metadata(&path).unwrap().len() > 0,
            "WAL journal mode writes the header, so the file is not empty"
        );

        db.migrate().await.unwrap();

        let backup = path.with_extension("sqlite.pre-migration.bak");
        assert!(
            backup.exists(),
            "a fresh create still satisfies `applied < target` with a non-empty file"
        );
    }

    /// The canonical baseline holds the **whole** schema.
    ///
    /// **The migration-count assertion is deliberate.** It fails the moment
    /// someone adds a file, which is the right moment to ask whether the change
    /// belongs in a forward migration or in the baseline
    /// (`versioning-policy.md` §4). Before the first release the answer is the
    /// baseline; either way the decision gets made rather than defaulted into.
    ///
    /// The rest pins the schema itself - the table set, the index set, the
    /// column order of every table, the partial-index predicates, and the
    /// cascade count - so an edit to the baseline has to be deliberate too.
    ///
    /// The backup also runs on a fresh create - see
    /// [`tests::a_fresh_file_database_is_backed_up_before_its_first_migration`],
    /// which pins what actually happens rather than what is easy to assume.
    #[tokio::test]
    async fn canonical_baseline_contains_the_final_schema() {
        use sqlx::Row as _;

        assert_eq!(MIGRATOR.iter().count(), 1);
        let versions: Vec<i64> = MIGRATOR.iter().map(|m| m.version).collect();
        assert_eq!(versions, [1]);
        let db = HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();

        let tables = sqlx::query_scalar::<_, String>(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name != '_sqlx_migrations' ORDER BY name",
        )
        .fetch_all(db.pool())
        .await
        .unwrap();
        assert_eq!(
            tables,
            [
                "actuator_bindings",
                "actuator_states",
                "alert_episodes",
                "annotation_revisions",
                "annotations",
                "audit_log",
                "bench_cursors",
                "camera_captures",
                "camera_plants",
                "cameras",
                "cloud_sync_settings",
                "command_intents",
                "command_results",
                "commands",
                "component_calibrations",
                "component_names",
                "component_service",
                "component_units",
                "diagram_layouts",
                "dose_checks",
                "energy_tariff",
                "equipment",
                "equipment_plants",
                "event_types",
                "firmware_images",
                "firmware_releases",
                "firmware_updates",
                "grow_light_sensors",
                "grow_light_status",
                "grow_lights",
                "ha_entities",
                "hardware_models",
                "history_gaps",
                "hub_secrets",
                "hub_settings",
                "idempotency_keys",
                "irrigation_state",
                "light_channels",
                "light_switch_log",
                "measurement_policies",
                "measurement_rollups",
                "measurement_streams",
                "measurements",
                "node_capabilities",
                "node_component_plans",
                "node_config_history",
                "node_config_versions",
                "node_diagnostics",
                "node_events",
                "node_isolation_periods",
                "node_power",
                "node_roles",
                "node_setup",
                "node_wiring",
                "nodes",
                "notification_log",
                "notification_settings",
                "notifications",
                "observer_changes",
                "observer_diagnostics",
                "observer_escalations",
                "observer_events",
                "observer_exports",
                "observer_rejects",
                "observer_streams",
                "offline_policies",
                "part_details",
                "part_pictures",
                "pending_cloud_events",
                "photo_data",
                "photo_quality",
                "photo_settings",
                "photo_sync",
                "photos",
                "plant_details",
                "plant_dry_state",
                "plant_events",
                "plant_lighting",
                "plant_lockouts",
                "plant_moisture_reference",
                "plant_profiles",
                "plant_rain",
                "plant_recommendations",
                "plant_state_current",
                "plant_threshold_state",
                "plants",
                "processed_messages",
                "quarantined_messages",
                "rain_gauge_state",
                "replay_progress",
                "scale_settings",
                "sensor_bindings",
                "sensor_stuck_state",
                "telemetry_storage",
                "user_species",
                "vision_reports",
                "watering_events",
            ]
        );

        let indexes = sqlx::query_scalar::<_, String>(
            "SELECT name FROM sqlite_schema WHERE type='index' AND sql IS NOT NULL ORDER BY name",
        )
        .fetch_all(db.pool())
        .await
        .unwrap();
        assert_eq!(
            indexes,
            [
                "attempts_by_delivery",
                "episode_time",
                "idx_actuator_latest",
                "idx_annotations_node_time",
                "idx_binding_plant",
                "idx_camera_captures_node",
                "idx_cameras_component",
                "idx_commands_open",
                "idx_component_calibrations",
                "idx_dose_checks_node",
                "idx_equipment_node",
                "idx_firmware_updates_node",
                "idx_intents_open",
                "idx_light_switch_log",
                "idx_meas_batch",
                "idx_meas_lookup",
                "idx_meas_stream",
                "idx_meas_time",
                "idx_node_config_history",
                "idx_node_events_kind",
                "idx_node_events_node_time",
                "idx_node_events_replay",
                "idx_node_isolation_periods",
                "idx_nodes_sleep_deadline",
                "idx_one_scale_draft",
                "idx_outbox_ready",
                "idx_photo_sync_ready",
                "idx_photos_subject",
                "idx_plant_events_time",
                "idx_plants_live",
                "idx_processed_received",
                "idx_reco_plant_time",
                "idx_results_node_time",
                "idx_watering_node_time",
                "idx_watering_plant_time",
                "journal_command_time",
                "journal_config_time",
                "journal_light_time",
                "journal_node_time",
                "journal_plant_time",
                "journal_settled_time",
                "journal_watering_time",
                "notification_due",
                "notification_history",
                "observer_object",
                "observer_related",
                "observer_samples",
                "observer_time",
                "one_problem",
                "uq_binding_control",
                "uq_command_result_command",
                "uq_grow_light_channel",
                "uq_measurement_batch_sample",
                "uq_open_water_intent",
            ]
        );

        async fn columns(db: &HubDb, table: &str) -> Vec<String> {
            sqlx::query_scalar("SELECT name FROM pragma_table_info(?) ORDER BY cid")
                .bind(table)
                .fetch_all(db.pool())
                .await
                .unwrap()
        }
        assert_eq!(
            columns(&db, "nodes").await,
            [
                "node_id",
                "name",
                "firmware_version",
                "boot_id",
                "last_sequence",
                "status",
                "clock_synced",
                "last_seen_at",
                "desired_config_version",
                "applied_config_version",
                "created_at",
                "status_json",
                "status_boot_generation",
                "status_sequence",
                "status_lwt_message_id",
                "protocol_version",
                "uptime_ms",
                "free_heap_bytes",
                "rssi_dbm",
                "sensors_json",
                "telemetry_interval_seconds",
                "drift_since",
                "connectivity_mode",
                "isolation_started_at",
                "last_time_sync_at",
                "power_mode",
                "wake_interval_seconds",
                "sleep_received_at",
                "expected_wake_at",
                "overdue_at",
                "missed_wake_count",
                "status_received_at",
                "desired_config_json",
                "peripherals_sent_version",
                "peripherals_confirmed_version"
            ]
        );
        assert_eq!(
            columns(&db, "plants").await,
            [
                "plant_id",
                "profile_id",
                "name",
                "species",
                "pot_volume_ml",
                "soil_type",
                "auto_watering_enabled",
                "lockout_reason",
                "lockout_since",
                "created_at",
                "deleted_at",
                "applied_preset_id",
                "applied_catalogue_version",
                "lockout_cleared_by",
                "lockout_cleared_at",
                "lockout_until"
            ]
        );
        assert_eq!(
            columns(&db, "measurements").await,
            [
                "id",
                "node_id",
                "sensor_id",
                "point",
                "kind",
                "value_num",
                "value_bool",
                "unit",
                "quality",
                "calibration_ref",
                "received_at",
                "node_time_ms",
                "boot_id",
                "sequence",
                "batch_id",
                "origin",
                "source_message_id",
                "sample_index",
                "time_basis"
            ]
        );

        let replay = sqlx::query(
            "SELECT \"notnull\" AS is_not_null,dflt_value,pk FROM pragma_table_info('replay_progress') WHERE name='through_node_seq'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(replay.get::<i64, _>("is_not_null"), 0);
        assert_eq!(replay.get::<Option<String>, _>("dflt_value"), None);
        assert_eq!(replay.get::<i64, _>("pk"), 0);

        assert_eq!(
            columns(&db, "command_intents").await,
            [
                "intent_id",
                "plant_id",
                "node_id",
                "kind",
                "requested_ml",
                "mode",
                "created_at",
                "intent_expires_at",
                "expected_delivery_after",
                "state",
                "command_id",
                "refusal_reason",
                "settled_at",
                "updated_at"
            ]
        );
        // An intent is not a command: `command_id` is nullable, and `commands`
        // gained no column (M6-022).
        let intent_command_id = sqlx::query(
            "SELECT \"notnull\" AS is_not_null FROM pragma_table_info('command_intents') WHERE name='command_id'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(intent_command_id.get::<i64, _>("is_not_null"), 0);
        assert_eq!(
            columns(&db, "commands").await,
            [
                "command_id",
                "node_id",
                "plant_id",
                "kind",
                "requested_ml",
                "mode",
                "issued_at",
                "expires_at",
                "status",
                "published_at",
                "settled_at",
                "reason"
            ],
            "M6 adds no column to `commands`"
        );
        assert_eq!(
            columns(&db, "irrigation_state").await,
            [
                "plant_id",
                "state",
                "state_since",
                "doses_this_cycle",
                "cycle_started_at",
                "last_cycle_completed_at",
                "wait_until",
                "active_command_id",
                "updated_at",
                "pre_dose_vwc",
                "pre_dose_grams"
            ]
        );

        for (name, fragment) in [
            ("uq_binding_control", "WHERE role='control'"),
            (
                "uq_measurement_batch_sample",
                "WHERE sample_index IS NOT NULL",
            ),
            (
                "idx_nodes_sleep_deadline",
                "WHERE connectivity_mode = 'sleeping'",
            ),
            (
                "uq_open_water_intent",
                "WHERE state = 'pending_for_node_wake' AND kind = 'water'",
            ),
        ] {
            let sql: String = sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE name=?")
                .bind(name)
                .fetch_one(db.pool())
                .await
                .unwrap();
            assert!(
                sql.contains(fragment),
                "{name} lost its partial predicate: {sql}"
            );
        }

        let cascades: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM (SELECT on_delete FROM pragma_foreign_key_list('sensor_bindings') UNION ALL SELECT on_delete FROM pragma_foreign_key_list('actuator_bindings') UNION ALL SELECT on_delete FROM pragma_foreign_key_list('measurement_policies') UNION ALL SELECT on_delete FROM pragma_foreign_key_list('offline_policies') UNION ALL SELECT on_delete FROM pragma_foreign_key_list('plant_dry_state') UNION ALL SELECT on_delete FROM pragma_foreign_key_list('plant_state_current') UNION ALL SELECT on_delete FROM pragma_foreign_key_list('plant_threshold_state')) WHERE on_delete='CASCADE'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(cascades, 7);
    }
}
