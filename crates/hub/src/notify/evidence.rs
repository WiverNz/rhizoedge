//! Ordered transitions from accepted domain writes. Only derived state is polled.
use super::*;

/// The rule of a queued change, None for a kind this build does not know.
/// `pump.stop_requested` is a journal fact, not a rule.
pub(super) fn change_rule(kind: &str) -> Option<Rule> {
    Some(match kind {
        "safety.lockout" => Rule::Lockout,
        "pump.fault" => Rule::Pump,
        "pump.supply_cut" => Rule::Supply,
        "pump.timer" => Rule::Timer,
        "node.watchdog" => Rule::Watchdog,
        "config.failure" => Rule::Config,
        "ota.failure" => Rule::Update,
        "watering.failure" => Rule::Watering,
        // A row this build does not know (written by a newer schema) is
        // parked, so it cannot hold back every later change.
        _ => return None,
    })
}

pub(super) async fn changes(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    for r in sqlx::query("SELECT * FROM observer_changes ORDER BY seq LIMIT 256")
        .fetch_all(pool)
        .await?
    {
        let seq: i64 = r.get("seq");
        let at: i64 = r.get("at");
        let kind: &str = r.get("kind");
        let value: i64 = r.get("value");
        let object = || Object {
            node: r.get("node_id"),
            plant: r.get("plant_id"),
            component: r.get("component_id"),
            simulated: r.get("simulated"),
            ..Object::default()
        };
        if kind == "pump.stop_requested" {
            sqlx::query("INSERT OR IGNORE INTO observer_events SELECT 'stop:'||seq,kind,'critical',at,at,'user',node_id,NULL,NULL,reference,json_object('http_status',value),simulated FROM observer_changes WHERE seq=?").bind(seq).execute(pool).await?;
        } else {
            let rule = change_rule(kind);
            if let Some(rule) = rule {
                let critical = !matches!(rule, Rule::Config | Rule::Update);
                observe(pool, s, rule, object(), value != 0, critical, at).await?;
                if matches!(rule, Rule::Watering) && value == 0 {
                    for cause in [Rule::Timer, Rule::Supply] {
                        observe(pool, s, cause, object(), false, true, at).await?;
                    }
                }
            } else {
                // Kept with its whole row, so a later build can replay it.
                let row = json!({"seq":seq,"kind":kind,"node_id":r.get::<Option<&str>,_>("node_id"),"plant_id":r.get::<Option<&str>,_>("plant_id"),"component_id":r.get::<Option<&str>,_>("component_id"),"at":at,"value":value,"simulated":r.get::<bool,_>("simulated"),"reference":r.get::<Option<&str>,_>("reference")});
                let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                park(
                    &mut tx,
                    "observer_changes",
                    &seq.to_string(),
                    kind,
                    "unknown_kind",
                    &row.to_string(),
                    now,
                )
                .await?;
                sqlx::query("DELETE FROM observer_changes WHERE seq=?")
                    .bind(seq)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                tracing::warn!(kind, "unknown observer change parked");
                continue;
            }
        }
        // Repeating after a crash re-applies the same level to one unique problem.
        sqlx::query("DELETE FROM observer_changes WHERE seq=?")
            .bind(seq)
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub(super) async fn node_health(
    pool: &SqlitePool,
    s: &Settings,
    obj: Object,
    now: i64,
    interval: i64,
) -> Result<()> {
    let r=sqlx::query("SELECT clock_synced,status_received_at,created_at,json_array_length(sensors_json) AS sensors,(SELECT max(received_at) FROM measurements WHERE node_id=nodes.node_id AND origin='live') AS last FROM nodes WHERE node_id=?")
        .bind(&obj.node).fetch_one(pool).await?;
    let max_age = crate::node::health::max_sample_age_seconds(interval) * 1000;
    if r.get::<Option<i64>, _>("status_received_at")
        .is_some_and(|t| now - t < max_age)
    {
        observe(
            pool,
            s,
            Rule::Clock,
            Object {
                node: obj.node.clone(),
                simulated: obj.simulated,
                ..Object::default()
            },
            !r.get::<bool, _>("clock_synced"),
            false,
            now,
        )
        .await?;
    }
    if r.get::<i64, _>("sensors") > 0 {
        let last = r.get::<Option<i64>, _>("last");
        let missing = now - last.unwrap_or_else(|| r.get("created_at")) >= max_age;
        if missing || last.is_some_and(|t| t <= now) {
            observe(pool, s, Rule::Telemetry, obj, missing, false, now).await?;
        }
    }
    Ok(())
}

pub(super) async fn diagnostics(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    // Only a bound moisture control input requires calibration. Raw EC and
    // temperature on the same probe must not cause a calibration alarm.
    let rows=sqlx::query("SELECT b.node_id,b.plant_id,b.sensor_id,n.simulated,m.quality,m.received_at,d.telemetry_interval_seconds FROM sensor_bindings b JOIN observer_nodes n USING(node_id) JOIN nodes d USING(node_id) JOIN measurements m ON m.id=(SELECT id FROM measurements WHERE node_id=b.node_id AND sensor_id=b.sensor_id AND kind=b.kind AND point=b.point AND origin='live' ORDER BY received_at DESC,id DESC LIMIT 1) WHERE b.kind='soil_moisture' AND b.role='control'").fetch_all(pool).await?;
    for r in rows {
        let quality: &str = r.get("quality");
        let age = now - r.get::<i64, _>("received_at");
        if matches!(quality, "ok" | "uncalibrated")
            && (0..crate::node::health::max_sample_age_seconds(r.get("telemetry_interval_seconds"))
                * 1000)
                .contains(&age)
        {
            observe(
                pool,
                s,
                Rule::Calibration,
                Object {
                    node: r.get("node_id"),
                    plant: r.get("plant_id"),
                    component: r.get("sensor_id"),
                    simulated: r.get("simulated"),
                    ..Object::default()
                },
                quality == "uncalibrated",
                false,
                now,
            )
            .await?;
        }
    }
    let rows=sqlx::query("SELECT d.node_id,d.payload_json,d.received_at,n.simulated,b.status_json,b.boot_id,b.status_boot_generation,p.boot,p.counters FROM node_diagnostics d JOIN observer_nodes n USING(node_id) JOIN nodes b USING(node_id) LEFT JOIN observer_diagnostics p USING(node_id) WHERE d.received_at>coalesce(p.at,-1)").fetch_all(pool).await?;
    for r in rows {
        let node: &str = r.get("node_id");
        let at: i64 = r.get("received_at");
        let parse = |key| {
            r.get::<Option<&str>, _>(key)
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .unwrap_or_default()
        };
        let data = parse("payload_json");
        let status = parse("status_json");
        if let (Some(a), Some(b)) = (
            data["boot_generation"].as_i64(),
            r.get::<Option<i64>, _>("status_boot_generation"),
        ) && a != b
        {
            continue;
        }
        let boot = r.get::<Option<&str>, _>("boot_id").unwrap_or_default();
        let baseline = if r.get::<Option<&str>, _>("boot") == Some(boot) {
            parse("counters")
        } else {
            Value::Null
        };
        let mut counters = json!({});
        let object = |component| Object {
            node: Some(node.into()),
            component,
            simulated: r.get("simulated"),
            ..Object::default()
        };
        if let Some(reason) = data["reset_reason"].as_str() {
            match reason {
                "watchdog" | "task_watchdog" | "int_watchdog" | "wdt" => {
                    observe(pool, s, Rule::Watchdog, object(None), true, true, at).await?
                }
                "power_on" | "software" | "deep_sleep" => {
                    observe(pool, s, Rule::Watchdog, object(None), false, true, at).await?
                }
                _ => (),
            }
        }
        for item in data["components"].as_array().into_iter().flatten() {
            let (Some(id), Some(healthy)) = (item["id"].as_str(), item["healthy"].as_bool()) else {
                continue;
            };
            let part = || object(Some(id.to_string()));
            if item["bus"].is_object() {
                observe(pool, s, Rule::Modbus, part(), !healthy, false, at).await?;
                for (field, rule) in [("crc", Rule::Crc), ("no_answer", Rule::Timeout)] {
                    let bus = &item["bus"];
                    let Some(count) = bus[field].as_u64() else {
                        continue;
                    };
                    let old = baseline[id][field].as_u64().unwrap_or_default();
                    let ok = bus["ok"].as_u64().unwrap_or_default();
                    let success = ok > baseline[id]["ok"].as_u64().unwrap_or_default();
                    if count.saturating_sub(old) >= 3 {
                        observe(pool, s, rule, part(), true, false, at).await?;
                    } else if count == old && healthy && success {
                        observe(pool, s, rule, part(), false, false, at).await?;
                    }
                }
                counters[id] = item["bus"].clone();
            } else if ["sensors", "displays", "actuators"].iter().any(|key| {
                status["capabilities"][key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|c| {
                        c["bus"] == "i2c"
                            && ["sensor_id", "display_id", "actuator_id"]
                                .iter()
                                .any(|k| c[k] == id)
                    })
            }) {
                observe(pool, s, Rule::I2c, part(), !healthy, false, at).await?;
            }
        }
        sqlx::query("INSERT OR REPLACE INTO observer_diagnostics VALUES(?,?,?,?)")
            .bind(node)
            .bind(at)
            .bind(boot)
            .bind(counters.to_string())
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub(super) async fn export(pool: &SqlitePool) -> Result<()> {
    use rhizo_storage::repo::outbox::{self, EventKind};
    let rows=sqlx::query("SELECT x.seq,e.*,a.id AS episode FROM observer_exports x JOIN observer_events e ON e.id=x.event_id LEFT JOIN alert_episodes a ON a.id=e.correlation_id WHERE (SELECT enabled FROM cloud_sync_settings WHERE singleton=1)=1 ORDER BY x.seq LIMIT 64").fetch_all(pool).await?;
    for r in rows {
        let seq: i64 = r.get("seq");
        let kind: &str = r.get("kind");
        let stage = kind.rsplit('.').next();
        let at: i64 = r.get("occurred_at");
        let payload = json!({"schema_version":1,"id":r.get::<&str,_>("id"),"revision":seq,"kind":kind,"stage":stage,"episode":r.get::<Option<&str>,_>("episode"),"severity":r.get::<&str,_>("severity"),"source":r.get::<&str,_>("source"),"node_id":r.get::<Option<&str>,_>("node_id"),"plant_id":r.get::<Option<&str>,_>("plant_id"),"component_id":r.get::<Option<&str>,_>("component_id"),"correlation_id":r.get::<Option<&str>,_>("correlation_id"),"occurred_at":at,"data":serde_json::from_str::<Value>(r.get("data")).unwrap_or_default()});
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        if sqlx::query("DELETE FROM observer_exports WHERE seq=?")
            .bind(seq)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1
            && outbox::emit(&mut tx, EventKind::OBSERVER_EVENT, &payload, at)
                .await
                .map_err(|_| sqlx::Error::Protocol("observer outbox".into()))?
                .is_none()
        {
            tx.rollback().await?;
            break;
        }
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::{TestApi, base};

    #[tokio::test]
    async fn latch_between_passes_replayed_once() {
        let a = TestApi::start().await;
        let pool = a.db.pool();
        let now = base().timestamp_millis();
        rhizo_storage::repo::outbox::configure(&a.db, true, 10000)
            .await
            .unwrap();
        for kind in [
            "lockout_set",
            "lockout_cleared",
            "lockout_set",
            "lockout_cleared",
        ] {
            sqlx::query("INSERT OR IGNORE INTO plant_events VALUES(?,'fern',?,'critical',?,?)")
                .bind(kind)
                .bind(kind)
                .bind(json!({"reason":"leak","private":"should-not-copy"}).to_string())
                .bind(now)
                .execute(pool)
                .await
                .unwrap();
        }
        let b = TestApi::start_on(a.db.clone()).await;
        for _ in 0..2 {
            pass(b.db.pool(), now + 5, true).await.unwrap();
        }
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM alert_episodes WHERE kind='safety.lockout' AND opened IS NOT NULL AND resolved IS NOT NULL").fetch_one(pool).await.unwrap();
        assert_eq!(count, 1);
        let entries:Vec<String>=sqlx::query_scalar("SELECT payload_json FROM pending_cloud_events WHERE kind='observer.event' AND payload_json LIKE '%safety.lockout%' ORDER BY json_extract(payload_json,'$.revision')").fetch_all(pool).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert!(
            entries[0].contains("active")
                && entries[1].contains("resolved")
                && !entries.join("").contains("private")
        );
    }

    #[tokio::test]
    async fn escalate_once_even_after_restart() {
        let a = TestApi::start().await;
        let pool = a.db.pool();
        let s = Settings {
            escalate_s: 60,
            delay_s: Some(0),
            ..Settings::default()
        };
        observe(pool, &s, Rule::Pump, Object::default(), true, true, 1000)
            .await
            .unwrap();
        for now in [60999, 61000, 121000] {
            routes::escalate(pool, &s, now).await.unwrap();
            let count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM notifications WHERE stage='escalated'")
                    .fetch_one(pool)
                    .await
                    .unwrap();
            assert_eq!(count, i64::from(now >= 61000));
        }
    }
}
