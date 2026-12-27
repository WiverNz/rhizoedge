//! Power and energy in the observer (PRD 210, ADR-036): low estimated energy,
//! failed wakes, the energy budget, the supply range and a misconfigured fuel
//! gauge (MOD-16: the rules of one feature in its own module, as `scales.rs`).
//! Telemetry and estimates only: nothing here grants or refuses watering.
use super::*;

/// Failed wakes in a row before the alert opens.
const WAKE_FAILURE_STREAK: u64 = 3;

/// Energy and wake problems of Nodes with power settings (PRD 210).
///
/// A Node that is absent is `node.offline`, never `power.energy_low`: an
/// absence is not evidence of an empty power bank.
pub(super) async fn pass(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    let rows = sqlx::query("SELECT p.node_id,p.energy_state,p.source,o.simulated,n.status_json,n.telemetry_interval_seconds FROM node_power p JOIN observer_nodes o USING(node_id) JOIN nodes n USING(node_id)").fetch_all(pool).await?;
    for r in rows {
        let node = || Object {
            node: r.get("node_id"),
            simulated: r.get("simulated"),
            ..Object::default()
        };
        let state: &str = r.get("energy_state");
        if state != "unknown" {
            let low = matches!(state, "low" | "critical");
            observe(
                pool,
                s,
                Rule::EnergyLow,
                node(),
                low,
                state == "critical",
                now,
            )
            .await?;
        }
        let status: Option<Value> = r
            .get::<Option<&str>, _>("status_json")
            .and_then(|t| serde_json::from_str(t).ok());
        if let Some(streak) = status
            .as_ref()
            .and_then(|v| v["power"]["cycle"]["failed_streak"].as_u64())
        {
            observe(
                pool,
                s,
                Rule::WakeFailures,
                node(),
                streak >= WAKE_FAILURE_STREAK,
                false,
                now,
            )
            .await?;
        }
        let source: Option<rhizo_domain::energy::Source> = r
            .get::<Option<&str>, _>("source")
            .and_then(|t| serde_json::from_str(t).ok());
        let Some(src) = source else { continue };
        let max_gap = r.get::<i64, _>("telemetry_interval_seconds").max(10) * 3_000;
        if let Some(gauge) = src.gauge.clone() {
            let node_id: &str = r.get("node_id");
            let on_gauge = || Object {
                component: Some(gauge.clone()),
                ..node()
            };
            let latest = |kind: &'static str| {
                sqlx::query_as::<_, (f64, i64)>("SELECT value_num,received_at FROM measurements WHERE node_id=? AND sensor_id=? AND kind=? AND value_num IS NOT NULL AND quality IN ('ok','suspect') ORDER BY received_at DESC LIMIT 1")
                    .bind(node_id)
                    .bind(gauge.clone())
                    .bind(kind)
                    .fetch_optional(pool)
            };
            // 3 sealed, 4 another variant, 5 update given up: reported at
            // every reading while they last, so the latest one is the state.
            if let Some((code, _)) = latest("battery_gauge_event")
                .await?
                .filter(|(_, at)| now - at < max_gap * 2)
            {
                let wrong = matches!(code as i64, 3..=5);
                observe(pool, s, Rule::Gauge, on_gauge(), wrong, false, now).await?;
            }
            if src.monitor.is_none()
                && (src.min_voltage.is_some() || src.max_voltage.is_some())
                && let Some((v, _)) = latest("battery_voltage")
                    .await?
                    .filter(|(_, at)| now - at < max_gap * 2)
            {
                let out = src.min_voltage.is_some_and(|lo| v < lo)
                    || src.max_voltage.is_some_and(|hi| v > hi);
                observe(pool, s, Rule::SupplyRange, on_gauge(), out, false, now).await?;
            }
        }
        let Some(monitor) = src.monitor.clone() else {
            continue;
        };
        let on_monitor = || Object {
            component: Some(monitor.clone()),
            ..node()
        };
        if let Some(budget) = src.daily_budget_wh {
            let samples: Vec<(i64, f64)> = sqlx::query_as("SELECT received_at,value_num FROM measurements WHERE node_id=? AND sensor_id=? AND kind='load_power' AND quality='ok' AND value_num IS NOT NULL AND received_at>=? ORDER BY received_at").bind(r.get::<&str, _>("node_id")).bind(&monitor).bind(now - 86_400_000).fetch_all(pool).await?;
            let sum = rhizo_domain::energy::integrate(&samples, max_gap);
            // Judged only on half a day of readings or more, and scaled to a day.
            if sum.covered_ms >= 43_200_000 {
                let per_day = sum.wh * 86_400_000.0 / sum.covered_ms as f64;
                observe(
                    pool,
                    s,
                    Rule::Budget,
                    on_monitor(),
                    per_day > budget,
                    false,
                    now,
                )
                .await?;
            }
        }
        if src.min_voltage.is_some() || src.max_voltage.is_some() {
            let latest: Option<(f64, i64)> = sqlx::query_as("SELECT value_num,received_at FROM measurements WHERE node_id=? AND sensor_id=? AND kind='load_voltage' AND quality='ok' AND value_num IS NOT NULL ORDER BY received_at DESC LIMIT 1").bind(r.get::<&str, _>("node_id")).bind(&monitor).fetch_optional(pool).await?;
            if let Some((v, at)) = latest.filter(|(_, at)| now - at < max_gap * 2) {
                let _ = at;
                let out = src.min_voltage.is_some_and(|lo| v < lo)
                    || src.max_voltage.is_some_and(|hi| v > hi);
                observe(pool, s, Rule::SupplyRange, on_monitor(), out, false, now).await?;
            }
        }
    }
    Ok(())
}
