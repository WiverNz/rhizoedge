//! Nodes in the observer: unreachable (`node.offline`), the health of a
//! reachable one, and a configuration the Node has not taken
//! (`config.drift`). MOD-16: the rules of one subject in its own module.
use super::*;

pub(super) async fn pass(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    let rows = sqlx::query("SELECT node_id,simulated,status,drift_since,applied_config_version,desired_config_version,connectivity_mode,last_seen_at,telemetry_interval_seconds,wake_interval_seconds,power_mode FROM nodes JOIN observer_nodes USING(node_id)").fetch_all(pool).await?;
    for r in rows {
        let node = || Object {
            node: r.get("node_id"),
            simulated: r.get("simulated"),
            ..Object::default()
        };
        let status: &str = r.get("status");
        let interval = crate::node::health::liveness_interval_seconds(
            r.get("power_mode"),
            r.get("telemetry_interval_seconds"),
            r.get("wake_interval_seconds"),
        );
        let stale = r.get::<Option<i64>, _>("last_seen_at").is_some_and(|at| {
            now - at >= crate::node::health::max_sample_age_seconds(interval) * 1000
        });
        if matches!(status, "online" | "offline")
            && r.get::<&str, _>("connectivity_mode") != "sleeping"
        {
            observe(
                pool,
                s,
                Rule::Offline,
                node(),
                status == "offline" || stale,
                false,
                now,
            )
            .await?;
        }
        if status == "online" && !stale && r.get::<&str, _>("connectivity_mode") != "sleeping" {
            evidence::node_health(pool, s, node(), now, interval).await?;
        }
        if let Some(version) = r.get::<Option<i64>, _>("applied_config_version") {
            let drift = version != r.get::<i64, _>("desired_config_version");
            if !drift
                || (r.get::<&str, _>("connectivity_mode") != "sleeping"
                    && r.get::<Option<i64>, _>("drift_since").is_some_and(|t| {
                        now - t >= 2000 * r.get::<i64, _>("telemetry_interval_seconds")
                    }))
            {
                observe(pool, s, Rule::Drift, node(), drift, false, now).await?;
            }
        }
    }
    Ok(())
}
