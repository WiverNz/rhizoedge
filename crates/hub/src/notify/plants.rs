//! Plants in the observer: thresholds of a plant's readings
//! (`plant.threshold`, `power.voltage`, `power.current`) and its watering
//! lockouts (`safety.lockout`). MOD-16: the rules of one subject in its own
//! module. Diagnostic only: a lockout itself lives in the irrigation code.
use super::*;

pub(super) async fn pass(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    let rows = sqlx::query("SELECT plant_id,kind,severity,coalesce(simulated,0) simulated FROM plant_threshold_state LEFT JOIN observer_plants USING(plant_id)").fetch_all(pool).await?;
    for r in rows {
        let severity: &str = r.get("severity");
        if matches!(severity, "warning" | "critical" | "normal") {
            observe(
                pool,
                s,
                match r.get::<&str, _>("kind") {
                    "load_voltage" => Rule::Voltage,
                    "load_current" => Rule::Current,
                    _ => Rule::Threshold,
                },
                Object {
                    plant: r.get("plant_id"),
                    metric: r.get("kind"),
                    simulated: r.get("simulated"),
                    ..Object::default()
                },
                severity != "normal",
                severity == "critical",
                now,
            )
            .await?;
        }
    }
    let rows = sqlx::query("SELECT plant_id,reason,coalesce(simulated,0) simulated FROM plant_lockouts LEFT JOIN observer_plants USING(plant_id)").fetch_all(pool).await?;
    for r in rows {
        observe(
            pool,
            s,
            Rule::Lockout,
            Object {
                plant: r.get("plant_id"),
                component: r.get("reason"),
                simulated: r.get("simulated"),
                ..Object::default()
            },
            true,
            true,
            now,
        )
        .await?;
    }
    let rows = sqlx::query("SELECT * FROM alert_episodes e WHERE resolved IS NULL AND kind='safety.lockout' AND NOT EXISTS(SELECT 1 FROM plant_lockouts p WHERE p.plant_id=e.plant_id AND p.reason=e.component_id)").fetch_all(pool).await?;
    for r in rows {
        observe(pool, s, Rule::Lockout, Object::from(&r), false, true, now).await?;
    }
    Ok(())
}
