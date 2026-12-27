//! Scales in the observer (M16): health, reservoir level and use, and the
//! dose check of completed waterings. Diagnostic only: nothing here sends a
//! command, retries a dose or changes a watering decision.
use super::*;
use crate::scale;

/// Readings older than this say nothing about the scale now.
const FRESH_MS: i64 = 15 * 60_000;

pub(super) async fn pass(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    let found: Vec<(String, String, bool)> = sqlx::query_as("SELECT n.node_id, json_extract(c.value,'$.sensor_id'), o.simulated FROM nodes n JOIN observer_nodes o USING(node_id), json_each(CASE WHEN json_valid(n.sensors_json) THEN n.sensors_json ELSE '[]' END) c WHERE json_extract(c.value,'$.model') IN ('nau7802','kit0176') AND json_extract(c.value,'$.sensor_id') IS NOT NULL")
        .fetch_all(pool)
        .await?;
    for (node, component, simulated) in found {
        let obj = || Object {
            node: Some(node.clone()),
            component: Some(component.clone()),
            simulated,
            ..Object::default()
        };
        module_events(pool, s, &node, &component, &obj(), now).await?;
        let raws = scale::raws(pool, &node, &component, now - 6 * 3_600_000, 400).await?;
        let Some(last) = raws.last().filter(|r| now - r.at < FRESH_MS) else {
            // No fresh evidence: nothing opens and nothing closes.
            continue;
        };
        observe(
            pool,
            s,
            Rule::ScaleUnavailable,
            obj(),
            last.fault(),
            false,
            now,
        )
        .await?;
        if last.fault() {
            continue;
        }
        let cal = scale::calibration(pool, &node, &component).await?;
        let (settings, tare, previous) = scale::settings(pool, &node, &component).await?;
        // At a converter rail, or above the load cell's rating with the
        // platform it carries: either way no mass is trusted from it.
        let above = cal
            .as_ref()
            .zip(last.raw)
            .is_some_and(|(c, r)| settings.above_rated(c.grams(r)));
        observe(
            pool,
            s,
            Rule::ScaleOverload,
            obj(),
            last.saturated() || above,
            false,
            now,
        )
        .await?;
        // A scale that answers without a calibration for this physical unit
        // (new, or its load cell or ADC replaced) needs one before any gram.
        observe(
            pool,
            s,
            Rule::Calibration,
            Object {
                metric: Some("scale".into()),
                ..obj()
            },
            cal.is_none(),
            false,
            now,
        )
        .await?;
        let Some(cal) = cal else { continue };
        let unit = scale::unit(pool, &node, &component).await?;
        let ms = scale::masses(
            &raws,
            &cal,
            &settings,
            tare.filter(|(_, u)| *u == unit).map(|(g, _)| g),
        );
        let recent: Vec<&scale::Mass> = ms.iter().rev().take(5).collect();
        if recent.len() == 5 && recent.iter().all(|m| !m.stable) {
            observe(pool, s, Rule::ScaleUnstable, obj(), true, false, now).await?;
        } else if recent.first().is_some_and(|m| m.stable) {
            observe(pool, s, Rule::ScaleUnstable, obj(), false, false, now).await?;
        }
        if settings.role == "reservoir"
            && let Some(m) = ms.iter().rev().find(|m| m.stable)
        {
            let water = m.net_g - settings.container_g.unwrap_or(0.0);
            if let Some(low) = settings.low_water_g {
                let margin = settings.capacity_g.map_or(50.0, |c| (c * 0.05).max(50.0));
                if water < low {
                    observe(pool, s, Rule::ReservoirLow, obj(), true, false, now).await?;
                } else if water >= low + margin {
                    observe(pool, s, Rule::ReservoirLow, obj(), false, false, now).await?;
                }
            }
            let step = settings.capacity_g.map_or(50.0, |c| (c * 0.05).max(50.0));
            if let Some((before, _)) = previous
                && m.net_g - before > step
            {
                record(pool, Fact::Component { kind: "reservoir.refilled", node: &node, component: &component, severity: "info", correlation: None, data: json!({"from_g": before, "to_g": m.net_g, "added_g": m.net_g - before}), key: format!("refill:{node}:{component}:{}", m.at) }, m.at).await?;
            }
            sqlx::query("INSERT INTO scale_settings(node_id,component_id,last_stable_g,last_stable_at,updated_at) VALUES(?,?,?,?,?) ON CONFLICT(node_id,component_id) DO UPDATE SET last_stable_g=excluded.last_stable_g,last_stable_at=excluded.last_stable_at")
                .bind(&node).bind(&component).bind(m.net_g).bind(m.at).bind(now).execute(pool).await?;
            let delivered: f64 = sqlx::query_scalar("SELECT coalesce(sum(json_extract(r.result_json,'$.delivered_ml')),0.0) FROM commands c JOIN command_results r USING(command_id) WHERE c.node_id=? AND c.kind IN ('water','calibrate') AND c.settled_at>=?")
                .bind(&node).bind(now - 6 * 3_600_000).fetch_one(pool).await?;
            let view = scale::reservoir(&ms, &settings, delivered);
            if view["available"] == true {
                observe(
                    pool,
                    s,
                    Rule::ReservoirLoss,
                    obj(),
                    view["unusual_loss"] == true,
                    false,
                    now,
                )
                .await?;
            }
        }
        dose_checks(
            pool, s, &node, &component, simulated, &cal, &settings, &ms, now,
        )
        .await?;
    }
    Ok(())
}

/// A measuring module's own buttons (DFRobot KIT0176, `scale_event`): each
/// press is recorded once, and a check of the Hub's calibration is asked for
/// until a known mass passes (`/verify`) or a new calibration is accepted.
/// The module's own tare and factor are never applied.
async fn module_events(
    pool: &SqlitePool,
    s: &Settings,
    node: &str,
    component: &str,
    obj: &Object,
    now: i64,
) -> Result<()> {
    // A press is a change of the flag from 0 (or from another code): whether
    // the kit clears it on reading is not documented, so a flag that stays
    // set is one press, not one per poll.
    let since = now - 24 * 3_600_000;
    let before: Option<f64> = sqlx::query_scalar("SELECT value_num FROM measurements WHERE node_id=? AND sensor_id=? AND kind='scale_event' AND origin='live' AND received_at<? AND value_num IS NOT NULL ORDER BY received_at DESC LIMIT 1")
        .bind(node).bind(component).bind(since).fetch_optional(pool).await?;
    let series: Vec<(f64, i64)> = sqlx::query_as("SELECT value_num, received_at FROM measurements WHERE node_id=? AND sensor_id=? AND kind='scale_event' AND origin='live' AND received_at>=? AND value_num IS NOT NULL ORDER BY received_at")
        .bind(node).bind(component).bind(since).fetch_all(pool).await?;
    let mut previous = before.unwrap_or(0.0);
    for (code, at) in &series {
        if *code > 0.0 && (*code - previous).abs() > 0.5 {
            let kind = if (*code - 1.0).abs() < 0.5 {
                "scale.module_tare"
            } else {
                "scale.module_calibrated"
            };
            record(
                pool,
                Fact::Component {
                    kind,
                    node,
                    component,
                    severity: "warning",
                    correlation: None,
                    data: json!({"code": code, "applied": false}),
                    key: format!("module:{node}:{component}:{at}"),
                },
                *at,
            )
            .await?;
        }
        previous = *code;
    }
    // The latest recorded press, also one older than the window.
    let pressed: Option<i64> = sqlx::query_scalar("SELECT max(occurred_at) FROM observer_events WHERE node_id=? AND component_id=? AND kind IN ('scale.module_tare','scale.module_calibrated')")
        .bind(node).bind(component).fetch_one(pool).await?;
    let Some(pressed) = pressed else {
        return Ok(());
    };
    let checked: Option<i64> = sqlx::query_scalar("SELECT max(occurred_at) FROM observer_events WHERE node_id=? AND component_id=? AND ((kind='scale.verified' AND json_extract(data,'$.passed')=1) OR kind='scale.calibrated')")
        .bind(node).bind(component).fetch_one(pool).await?;
    // A check at the same instant as the press proves nothing after it.
    let open = checked.is_none_or(|c| c <= pressed);
    observe(
        pool,
        s,
        Rule::ScaleCheck,
        Object {
            node: obj.node.clone(),
            component: obj.component.clone(),
            simulated: obj.simulated,
            ..Object::default()
        },
        open,
        false,
        now,
    )
    .await
}

/// Checks every completed dose of this Node the scale has seen settle.
#[allow(clippy::too_many_arguments)]
async fn dose_checks(
    pool: &SqlitePool,
    s: &Settings,
    node: &str,
    component: &str,
    simulated: bool,
    cal: &scale::Calibration,
    settings: &scale::Settings,
    ms: &[scale::Mass],
    now: i64,
) -> Result<()> {
    if !matches!(
        settings.role.as_str(),
        "reservoir" | "plant" | "dose" | "calibration"
    ) {
        return Ok(());
    }
    let rows = sqlx::query("SELECT c.command_id, c.kind, c.plant_id, c.issued_at, c.settled_at, c.requested_ml, CAST(json_extract(r.result_json,'$.delivered_ml') AS REAL) AS estimated, CAST(json_extract(r.result_json,'$.duration_ms') AS REAL) AS duration_ms, json_extract(r.result_json,'$.clamped') AS clamped FROM commands c JOIN command_results r USING(command_id) WHERE c.node_id=? AND c.status='completed' AND c.settled_at BETWEEN ? AND ? AND c.kind IN ('water','calibrate') AND NOT EXISTS(SELECT 1 FROM dose_checks d WHERE d.command_id=c.command_id AND d.component_id=?) ORDER BY c.settled_at")
        .bind(node).bind(now - 2 * 3_600_000).bind(now - 60_000).bind(component)
        .fetch_all(pool).await?;
    for r in rows {
        let plant: Option<String> = r.get("plant_id");
        // A plant scale says something only about its own plant.
        if settings.role == "plant" && (settings.plant_id.is_none() || settings.plant_id != plant) {
            continue;
        }
        // A calibration scale weighs calibration runs only, a dose scale the rest.
        if (settings.role == "calibration") != (r.get::<&str, _>("kind") == "calibrate")
            && settings.role != "reservoir"
        {
            continue;
        }
        let issued: i64 = r.get("issued_at");
        let settled: i64 = r.get("settled_at");
        let after = scale::steady(ms, settled + 5_000, settled + 180_000);
        if after.is_none() && now < settled + 600_000 {
            // Still settling: look again on a later pass.
            continue;
        }
        let before = scale::steady(ms, issued - 120_000, issued);
        let estimated: Option<f64> = r.get("estimated");
        let requested: Option<f64> = r.get("requested_ml");
        // The dose the Hub can calculate, independent of what the Node says
        // it delivered (it cannot know): the request, or for a calibration
        // run its run time at the pump's calibrated rate. A clamped request
        // takes the Node's estimate for the shortened run.
        let duration: Option<f64> = r.get("duration_ms");
        let clamped = r.get::<Option<bool>, _>("clamped").unwrap_or(false);
        let expected = match (requested, clamped) {
            (Some(ml), false) => Some(ml),
            _ => match (duration, pump_rate(pool, node).await?) {
                (Some(ms), Some(rate)) if r.get::<&str, _>("kind") == "calibrate" => {
                    Some(ms / 1000.0 * rate)
                }
                _ => estimated,
            },
        }
        .unwrap_or(0.0);
        let check = scale::check_dose(
            &settings.role,
            Some(cal),
            settings.density,
            before,
            after,
            expected,
        );
        let id: String = r.get("command_id");
        sqlx::query("INSERT OR IGNORE INTO dose_checks(command_id,node_id,component_id,role,outcome,requested_ml,estimated_ml,measured_g,measured_ml,min_detectable_g,mismatch,reason,checked_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)")
            .bind(&id).bind(node).bind(component).bind(&settings.role).bind(check.outcome).bind(requested).bind(estimated)
            .bind(check.measured_g).bind(check.measured_ml).bind(check.min_detectable_g).bind(check.mismatch).bind(check.reason).bind(now)
            .execute(pool).await?;
        // A reservoir that went down shows water left it, not that the plant got it.
        let witness = if settings.role == "reservoir" {
            "left_reservoir"
        } else {
            "arrived"
        };
        let data = json!({"command_id": id, "role": settings.role, "witness": witness, "requested_ml": requested, "estimated_ml": estimated, "measured_g": check.measured_g, "measured_ml": check.measured_ml, "min_detectable_g": check.min_detectable_g, "reason": check.reason});
        let severity = if check.outcome == "not_detected" {
            "warning"
        } else {
            "info"
        };
        record(
            pool,
            Fact::Component {
                kind: &format!("dose.{}", check.outcome),
                node,
                component,
                severity,
                correlation: Some(&id),
                data: data.clone(),
                key: format!("dose:{id}:{component}"),
            },
            now,
        )
        .await?;
        if check.mismatch {
            record(
                pool,
                Fact::Component {
                    kind: "dose.mismatch",
                    node,
                    component,
                    severity: "warning",
                    correlation: Some(&id),
                    data,
                    key: format!("dose-mismatch:{id}:{component}"),
                },
                now,
            )
            .await?;
        }
        let obj = || Object {
            node: Some(node.to_owned()),
            plant: plant.clone(),
            component: Some(component.to_owned()),
            simulated,
            ..Object::default()
        };
        match check.outcome {
            "not_detected" => observe(pool, s, Rule::NotDelivered, obj(), true, false, now).await?,
            "confirmed" => {
                observe(pool, s, Rule::NotDelivered, obj(), false, false, now).await?;
                observe(
                    pool,
                    s,
                    Rule::DoseMismatch,
                    obj(),
                    check.mismatch,
                    false,
                    now,
                )
                .await?;
            }
            // Inconclusive or unavailable: neither a problem nor its end.
            _ => {}
        }
    }
    Ok(())
}

/// The pump's calibrated rate, ml/s: the accepted calibration, else the
/// series being measured. None when the pump was never calibrated.
async fn pump_rate(pool: &SqlitePool, node: &str) -> Result<Option<f64>> {
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as("SELECT state, samples_json, result_json FROM component_calibrations WHERE node_id=? AND kind='pump_rate' AND state IN ('accepted','draft') ORDER BY state='accepted' DESC, updated_at DESC LIMIT 1")
        .bind(node).fetch_all(pool).await?;
    let Some((state, samples, result)) = rows.into_iter().next() else {
        return Ok(None);
    };
    if state == "accepted" {
        return Ok(result
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["estimate"]["ml_per_second"].as_f64()));
    }
    let runs: Vec<f64> = serde_json::from_str::<Value>(&samples)
        .unwrap_or_default()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some(s["measured_ml"].as_f64()? / (s["run_ms"].as_f64()? / 1000.0)))
        .filter(|r| r.is_finite() && *r > 0.0)
        .collect();
    Ok((!runs.is_empty()).then(|| runs.iter().sum::<f64>() / runs.len() as f64))
}
