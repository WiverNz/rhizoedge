//! A battery fuel gauge as the energy pages see it (ADR-036).
//!
//! Every reading carries what it is: a voltage the gauge measured, a state of
//! charge it **estimates**, a remaining capacity it **computes**. A reading the
//! gauge family does not have is listed as unavailable, never as zero, and a
//! reading the gauge has but did not send recently is missing, not old.
//! Remaining energy in Wh is always an estimate: capacity times a nominal
//! voltage, or a share of the source's usable energy.
use super::{NodeView, Result};
use rhizo_board_resources::gauges::{self, Measures};
use rhizo_domain::energy::Source;
use serde_json::{Value, json};

/// The kinds of each measure, in the order the page shows them.
pub const READINGS: [(Measures, &str); 8] = [
    (Measures::VOLTAGE, "battery_voltage"),
    (Measures::CHARGE, "battery_percent"),
    (Measures::CURRENT, "battery_current"),
    (Measures::POWER, "battery_power"),
    (Measures::REMAINING, "battery_remaining_capacity"),
    (Measures::FULL, "battery_full_capacity"),
    (Measures::TEMPERATURE, "battery_temperature"),
    (Measures::HEALTH, "battery_health"),
];

/// The gauge Component of a Node and what it says it is: driver-level model
/// and firmware, from the Node's last status.
#[must_use]
pub fn component(
    view: &NodeView,
    source: Option<&Source>,
) -> Option<(String, String, Option<String>)> {
    let id = source.and_then(|s| s.gauge.clone())?;
    let sensor = view
        .status
        .as_ref()?
        .capabilities
        .sensors
        .iter()
        .find(|s| s.sensor_id.as_str() == id)?;
    let model = sensor.hardware.model.clone()?;
    gauges::gauge(&model)?;
    Some((id, model, sensor.hardware.firmware.clone()))
}

/// Freshest values of the gauge, each within `max_age_ms`.
async fn latest(
    pool: &sqlx::SqlitePool,
    node: &str,
    sensor: &str,
    now_ms: i64,
    max_age_ms: i64,
) -> Result<Vec<(String, f64, i64, String)>> {
    sqlx::query_as(
        "SELECT kind,value_num,received_at,quality FROM measurements WHERE id IN (SELECT max(id) FROM measurements
         WHERE node_id=? AND sensor_id=? AND kind LIKE 'battery_%' AND value_num IS NOT NULL AND received_at>=?
         GROUP BY kind)",
    )
    .bind(node)
    .bind(sensor)
    .bind(now_ms - max_age_ms)
    .fetch_all(pool)
    .await
}

/// The state of charge the gauge reported last, if fresh and not suspect.
///
/// # Errors
/// Storage only.
pub async fn charge_percent(
    pool: &sqlx::SqlitePool,
    view: &NodeView,
    source: Option<&Source>,
    now_ms: i64,
) -> Result<Option<f64>> {
    let Some((sensor, _, _)) = component(view, source) else {
        return Ok(None);
    };
    let rows = latest(
        pool,
        &view.node_id,
        &sensor,
        now_ms,
        super::max_gap_ms(view) * 2,
    )
    .await?;
    Ok(rows
        .iter()
        .find(|r| r.0 == "battery_percent" && r.3 == "ok")
        .map(|r| r.1))
}

/// The gauge block of the energy summary.
///
/// # Errors
/// Storage only.
pub async fn view(
    pool: &sqlx::SqlitePool,
    view: &NodeView,
    source: Option<&Source>,
    usable_wh: Option<f64>,
    now_ms: i64,
) -> Result<Value> {
    let Some((sensor, model, firmware)) = component(view, source) else {
        return Ok(Value::Null);
    };
    let Some(family) = gauges::gauge(&model) else {
        return Ok(Value::Null);
    };
    let rows = latest(
        pool,
        &view.node_id,
        &sensor,
        now_ms,
        super::max_gap_ms(view) * 2,
    )
    .await?;
    let mut readings = serde_json::Map::new();
    let mut unavailable = Vec::new();
    for (m, kind) in READINGS {
        if !family.measures.has(m) {
            unavailable.push(kind);
            continue;
        }
        readings.insert(
            kind.into(),
            rows.iter()
                .find(|r| r.0 == kind)
                .map_or(Value::Null, |r| {
                    json!({"value": r.1, "quality": r.3, "at": crate::api::support::timestamp(r.2)})
                }),
        );
    }
    let event = rows
        .iter()
        .find(|r| r.0 == "battery_gauge_event")
        .map(|r| r.1);
    let get = |k: &str| rows.iter().find(|r| r.0 == k && r.3 == "ok").map(|r| r.1);
    let nominal_v = source
        .and_then(|s| s.battery.as_deref())
        .and_then(crate::api::components::battery_profile)
        .map(|b| b.nominal_v)
        .or_else(|| source.and_then(|s| s.cell_voltage))
        .unwrap_or(3.7);
    // Wh left: from the gauge's own remaining capacity where it has one, else
    // its state of charge applied to the source's usable energy. Both are
    // estimates, said so.
    let remaining = match (
        get("battery_remaining_capacity"),
        get("battery_percent"),
        usable_wh,
    ) {
        (Some(mah), _, _) => Some(json!({
            "wh": mah * nominal_v / 1000.0, "basis": "gauge_remaining_capacity",
            "nominal_v": nominal_v, "quality": "estimated",
        })),
        (None, Some(p), Some(all)) => Some(json!({
            "wh": all * p / 100.0, "basis": "gauge_charge_of_usable_energy",
            "quality": "estimated",
        })),
        _ => None,
    };
    let runtime_h = match (get("battery_remaining_capacity"), get("battery_current")) {
        (Some(mah), Some(a)) if a < -0.000_5 => Some(mah / (-a * 1000.0)),
        _ => None,
    };
    Ok(json!({
        "component_id": sensor,
        "model": model,
        "firmware": firmware,
        "measures": READINGS.iter().filter(|(m, _)| family.measures.has(*m)).map(|(_, k)| k).collect::<Vec<_>>(),
        "readings": readings,
        "unavailable": unavailable,
        "event": event,
        "remaining": remaining,
        "runtime_hours_at_present_current": runtime_h,
        "cutoff": rhizo_domain::battery::ups_cutoff(&model, firmware.as_deref()),
        "self_current_ua": {"active": finite(family.active_ua.0), "sleep": finite(family.sleep_ua.0)},
    }))
}

fn finite(v: f32) -> Option<f64> {
    v.is_finite().then_some(f64::from(v))
}

/// `(time_ms, watts)` drawn from the battery, from the gauge's power:
/// discharge only, a charging battery draws nothing from itself.
///
/// # Errors
/// Storage only.
pub async fn drawn_samples(
    pool: &sqlx::SqlitePool,
    node: &str,
    sensor: &str,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<(i64, f64)>> {
    let rows: Vec<(i64, f64)> = sqlx::query_as(
        "SELECT received_at,value_num FROM measurements WHERE node_id=? AND sensor_id=? AND kind='battery_power'
         AND quality='ok' AND value_num IS NOT NULL AND received_at>=? AND received_at<? ORDER BY received_at",
    )
    .bind(node)
    .bind(sensor)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(t, w)| (t, (-w).max(0.0))).collect())
}

/// The battery list of the interface: every profile of the catalog, every
/// gauge module, and what each pairing means.
#[must_use]
pub fn batteries() -> Value {
    let catalog: Value =
        serde_json::from_str(include_str!("../../../../docs/hardware/catalog.json"))
            .unwrap_or(Value::Null);
    let profiles: Vec<rhizo_domain::battery::BatteryProfile> = catalog["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p.get("battery").is_some())
        .filter_map(|p| crate::api::components::battery_profile(p["part"].as_str()?))
        .collect();
    let modules: Vec<(String, String, rhizo_domain::battery::ModuleFacts)> = catalog["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let facts = serde_json::from_value(c.get("gauge")?.clone()).ok()?;
            Some((
                c["model"].as_str()?.to_owned(),
                c["name"].as_str()?.to_owned(),
                facts,
            ))
        })
        .collect();
    let pairs: Vec<Value> = profiles
        .iter()
        .flat_map(|b| {
            modules.iter().map(move |(model, _, facts)| {
                let checks = rhizo_domain::battery::compatibility(b, facts, None);
                json!({
                    "battery": b.id, "module": model,
                    "allowed": rhizo_domain::battery::allowed(&checks), "checks": checks,
                    "preferred_charge_ma": rhizo_domain::battery::preferred_charge(b, facts),
                    "parameters": rhizo_domain::battery::gauge_parameters(facts, Some(b), None, None, false),
                })
            })
        })
        .collect();
    json!({
        "batteries": profiles.iter().map(|b| json!({
            "id": b.id, "name": b.name, "profile": b,
            "rated_wh": b.rated_wh(None).map(|(wh, derived)| json!({"wh": wh, "from_capacity": derived})),
            "terminate_mv": rhizo_domain::battery::terminate_mv(b),
        })).collect::<Vec<_>>(),
        "modules": modules.iter().map(|(model, name, facts)| {
            let family = gauges::gauge(&facts.gauge);
            json!({
                "model": model, "name": name, "gauge": facts.gauge, "facts": facts,
                "measures": family.map(|f| READINGS.iter().filter(|(m, _)| f.measures.has(*m)).map(|(_, k)| *k).collect::<Vec<_>>()),
                "configurable": family.is_some_and(|f| f.configurable),
            })
        }).collect::<Vec<_>>(),
        "pairs": pairs,
    })
}
