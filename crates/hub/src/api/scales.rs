//! `/nodes/{id}/scales/{component}`: one load-cell scale (M16, PRD 160).
//!
//! The Node sends raw counts. Calibration is a two-point series (zero, then a
//! known reference mass) bound to the scale's current physical unit; tare is
//! a separate offset that never changes the calibration. Nothing here sends
//! a command: a scale is observed, never driven.
use super::{
    ApiState,
    support::{error, error_with, storage_error, timestamp},
};
use crate::scale;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// The scale routes (M16). Merged into the main router before its layers, so
/// origin checks, the change log, the body limit, metrics, CORS and the
/// timeout apply as to every other route (MOD-08). Observation only: none of
/// them sends a command.
pub(super) fn routes() -> Router<ApiState> {
    use super::annotations::preflight;
    use routing::{delete, post};
    Router::new()
        .route("/api/v1/scales", routing::get(list))
        .route(
            "/api/v1/nodes/{id}/scales/{component_id}",
            routing::get(get).put(put).options(preflight),
        )
        .route(
            "/api/v1/nodes/{id}/scales/{component_id}/zero",
            post(zero).options(preflight),
        )
        .route(
            "/api/v1/nodes/{id}/scales/{component_id}/reference",
            post(reference).options(preflight),
        )
        .route(
            "/api/v1/nodes/{id}/scales/{component_id}/accept",
            post(accept).options(preflight),
        )
        .route(
            "/api/v1/nodes/{id}/scales/{component_id}/calibration",
            delete(discard).options(preflight),
        )
        .route(
            "/api/v1/nodes/{id}/scales/{component_id}/verify",
            post(verify).options(preflight),
        )
        .route(
            "/api/v1/nodes/{id}/scales/{component_id}/tare",
            post(tare).delete(untare).options(preflight),
        )
        .route(
            "/api/v1/nodes/{id}/scales/{component_id}/{analysis}",
            routing::get(analysis),
        )
}

/// How far back a calibration step looks for a still series.
const WINDOW_MS: i64 = 90_000;

async fn model(
    state: &ApiState,
    node: &str,
    component: &str,
) -> Result<Option<(String, bool)>, sqlx::Error> {
    let Some(n) = super::hardware::one(state, node).await? else {
        return Ok(None);
    };
    let found = n["components"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["id"] == component)
        .cloned();
    Ok(found.and_then(|c| {
        let m = c["model"].as_str()?.to_owned();
        scale::is_scale_model(&m).then_some((m, n["simulated"] == true))
    }))
}

fn gone() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "scale_not_found",
        "the Node reports no scale with this ID",
    )
}

/// 409 for a draft series changed by another request meanwhile.
fn draft_changed() -> Response {
    error(
        StatusCode::CONFLICT,
        "calibration_changed",
        "the series changed meanwhile; check it again",
    )
}

/// The draft calibration of the current unit.
async fn draft(
    state: &ApiState,
    node: &str,
    component: &str,
) -> Result<Option<(String, Value, String)>, sqlx::Error> {
    let unit = scale::unit(state.db.pool(), node, component).await?;
    let row: Option<(String, String)> = sqlx::query_as("SELECT calibration_id, samples_json FROM component_calibrations WHERE node_id=? AND component_id=? AND kind='scale_factor' AND state='draft' AND unit=? ORDER BY updated_at DESC LIMIT 1")
        .bind(node).bind(component).bind(unit).fetch_optional(state.db.pool()).await?;
    // With the stored text: the revision is a digest of it, here and at the
    // acceptance.
    Ok(row.map(|(id, s)| (id, serde_json::from_str(&s).unwrap_or_default(), s)))
}

/// command, outcome, measured g, requested ml, mismatch, reason, checked at.
type CheckRow = (
    String,
    String,
    Option<f64>,
    Option<f64>,
    i64,
    Option<String>,
    i64,
);

/// `GET`: current mass, quality, tare, calibration and settings.
pub async fn get(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
) -> Response {
    match view(&state, &node, &component).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => gone(),
        Err(_) => storage_error(),
    }
}

async fn view(state: &ApiState, node: &str, component: &str) -> Result<Option<Value>, sqlx::Error> {
    let Some((model, simulated)) = model(state, node, component).await? else {
        return Ok(None);
    };
    let pool = state.db.pool();
    let now = state.clock.now().timestamp_millis();
    let unit = scale::unit(pool, node, component).await?;
    let (settings, tare, _) = scale::settings(pool, node, component).await?;
    let cal = scale::calibration(pool, node, component).await?;
    let raws = scale::raws(pool, node, component, now - 6 * 3_600_000, 400).await?;
    let tare_g = tare.filter(|(_, u)| *u == unit).map(|(g, _)| g);
    let masses = cal
        .as_ref()
        .map(|c| scale::masses(&raws, c, &settings, tare_g))
        .unwrap_or_default();
    let last = raws.last();
    let quality = match last {
        None => "no_data",
        Some(r) if r.fault() => "fault",
        Some(r) if r.saturated() => "overload",
        Some(_) if cal.is_none() => "uncalibrated",
        Some(r) if masses.last().is_some_and(|m| m.at == r.at && !m.stable) => "unstable",
        Some(_) => "ok",
    };
    let drafted = draft(state, node, component).await?;
    let draft_id = drafted.as_ref().map(|(id, _, _)| id.clone());
    let draft_revision = drafted
        .as_ref()
        .map(|(_, _, raw)| scale::draft_revision(raw));
    let draft = drafted.map(|(_, s, _)| s);
    let preview = draft.as_ref().and_then(|d| {
        let zero = (d["zero"]["mean"].as_f64()?, d["zero"]["sd"].as_f64()?);
        let reference = (d["reference"]["mean"].as_f64()?, d["reference"]["sd"].as_f64()?);
        Some(match scale::compute(zero, reference, d["reference"]["grams"].as_f64()?) {
            Ok(c) => json!({"ok": true, "calibration": c, "current_g": last.and_then(|r| r.raw).map(|r| c.grams(r)), "resolution_g": 1.0 / c.counts_per_gram.abs(), "min_detectable_g": c.min_detectable_g()}),
            Err(problem) => json!({"ok": false, "problem": problem}),
        })
    });
    let verifications: Option<Value> = sqlx::query_scalar::<_, Option<String>>("SELECT json_extract(result_json,'$.verifications') FROM component_calibrations WHERE node_id=? AND component_id=? AND kind='scale_factor' AND state='accepted' AND unit=? ORDER BY updated_at DESC LIMIT 1")
        .bind(node).bind(component).bind(unit).fetch_optional(pool).await?.flatten().and_then(|t| serde_json::from_str(&t).ok());
    let checks: Vec<CheckRow> = sqlx::query_as("SELECT command_id, outcome, measured_g, requested_ml, mismatch, reason, checked_at FROM dose_checks WHERE node_id=? AND component_id=? ORDER BY checked_at DESC LIMIT 10")
        .bind(node).bind(component).fetch_all(pool).await?;
    Ok(Some(json!({
        "node_id": node, "component_id": component, "model": model, "unit": unit,
        "source": if simulated { "simulated" } else { "real" },
        "support": "implemented, simulator tested; not hardware verified",
        "settings": settings,
        "rated_g": settings.rated(),
        "above_rated": masses.last().is_some_and(|m| settings.above_rated(m.gross_g)),
        "load_cells": scale::LOAD_CELLS.iter().filter(|c| c.modules.contains(&model.as_str())).collect::<Vec<_>>(),
        // What the measuring module itself can do (catalog facts, not checks).
        "module": match model.as_str() {
            "kit0176" => json!({"low_power": false, "buttons": true, "channels": 1, "addresses": ["0x64", "0x65", "0x66", "0x67"]}),
            _ => json!({"low_power": true, "buttons": false, "channels": 2, "addresses": ["0x2a"]}),
        },
        "quality": quality,
        "latest": last.map(|r| json!({"at": timestamp(r.at), "raw": r.raw, "spread": r.spread, "node_quality": r.quality})),
        "mass": masses.last().map(|m| json!({"at": timestamp(m.at), "gross_g": m.gross_g, "net_g": m.net_g, "spread_g": m.spread_g, "stable": m.stable})),
        "tare_g": tare_g,
        "calibration": cal,
        "calibrated": cal.is_some(),
        "verifications": verifications,
        "draft": draft,
        // What `POST /accept` must name, so it accepts what was previewed.
        "draft_id": draft_id,
        "draft_revision": draft_revision,
        "preview": preview,
        "series": masses.iter().rev().take(120).rev().map(|m| json!([m.at, m.net_g, m.stable])).collect::<Vec<_>>(),
        "dose_checks": checks.into_iter().map(|(c, o, g, r, mm, why, at)| json!({"command_id": c, "outcome": o, "measured_g": g, "requested_ml": r, "mismatch": mm != 0, "reason": why, "at": timestamp(at)})).collect::<Vec<_>>(),
    })))
}

/// `PUT`: role and the reservoir or plant settings.
pub async fn put(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
    Json(s): Json<scale::Settings>,
) -> Response {
    if !s.valid() {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_scale_settings",
            "role, density 0.5-2, positive masses, a still-reading limit above 0 and a known load cell",
        );
    }
    let module = match model(&state, &node, &component).await {
        Ok(Some((m, _))) => m,
        Ok(None) => return gone(),
        Err(_) => return storage_error(),
    };
    if !s.fits(&module) {
        return error(
            StatusCode::BAD_REQUEST,
            "load_cell_mismatch",
            "this load cell is not wired to this measuring module",
        );
    }
    let now = state.clock.now().timestamp_millis();
    let pool = state.db.pool();
    let before = match scale::settings(pool, &node, &component).await {
        Ok((b, ..)) => b,
        Err(_) => return storage_error(),
    };
    // Another load cell is another scale: its calibration starts again.
    let swapped = before.load_cell.is_some() && before.load_cell != s.load_cell;
    if swapped
        && scale::new_unit(
            pool,
            &node,
            &component,
            Some(&module),
            now,
            Some("load cell changed"),
        )
        .await
        .is_err()
    {
        return storage_error();
    }
    let done = sqlx::query("INSERT INTO scale_settings(node_id,component_id,role,plant_id,container_g,capacity_g,density,low_water_g,stability_g,load_cell,rated_g,platform_g,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(node_id,component_id) DO UPDATE SET role=excluded.role,plant_id=excluded.plant_id,container_g=excluded.container_g,capacity_g=excluded.capacity_g,density=excluded.density,low_water_g=excluded.low_water_g,stability_g=excluded.stability_g,load_cell=excluded.load_cell,rated_g=excluded.rated_g,platform_g=excluded.platform_g,updated_at=excluded.updated_at")
        .bind(&node).bind(&component).bind(&s.role).bind(&s.plant_id).bind(s.container_g).bind(s.capacity_g).bind(s.density).bind(s.low_water_g).bind(s.stability_g).bind(&s.load_cell).bind(s.rated_g).bind(s.platform_g).bind(now)
        .execute(pool).await;
    if done.is_err() {
        return storage_error();
    }
    if swapped {
        let _ = super::components::record(
            &state.db,
            &node,
            now,
            "replaced",
            None,
            None,
            None,
            Some(&component),
        )
        .await;
    }
    get(State(state), Path((node, component))).await
}

/// A known mass, grams.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grams {
    /// The known mass on the platform.
    grams: f64,
}

/// A still series of raw counts from the last 90 s, or why not.
async fn series(
    state: &ApiState,
    node: &str,
    component: &str,
    fitted: scale::UnitNow,
) -> Result<Result<(f64, f64, usize, i64), Response>, sqlx::Error> {
    let now = state.clock.now().timestamp_millis();
    // Only readings of the unit fitted now (fourth review P2): never one
    // from before a replacement inside the window.
    let from = (now - WINDOW_MS).max(fitted.replaced_at.unwrap_or(i64::MIN));
    let raws = scale::raws(state.db.pool(), node, component, from, 30).await?;
    if raws.iter().any(scale::Raw::saturated) {
        return Ok(Err(error(
            StatusCode::CONFLICT,
            "overload",
            "the scale is at the end of its range",
        )));
    }
    Ok(match scale::raw_series(&raws) {
        Some((mean, sd, n)) if n >= 3 => Ok((mean, sd, n, now)),
        _ => Err(error_with(
            StatusCode::CONFLICT,
            "not_enough_readings",
            "wait for at least three still readings",
            json!({"readings": raws.len()}),
        )),
    })
}

/// Writes one step over the draft the request read at its start
/// ([`scale::write_draft`]); `Ok(false)` when another request changed or
/// created the draft meanwhile.
async fn save_draft(
    state: &ApiState,
    (node, component): (&str, &str),
    fitted: scale::UnitNow,
    seen: Option<&scale::DraftSeen>,
    key: &str,
    value: Value,
    model: (&str, bool),
) -> Result<bool, sqlx::Error> {
    let now = state.clock.now().timestamp_millis();
    let unit = fitted.unit;
    scale::write_draft(
        state.db.pool(),
        (node, component, unit),
        seen,
        key,
        value,
        model,
        now,
    )
    .await
}

/// The draft of the current unit as a request first reads it.
async fn seen(
    state: &ApiState,
    node: &str,
    component: &str,
) -> Result<Option<(Value, scale::DraftSeen)>, sqlx::Error> {
    Ok(draft(state, node, component)
        .await?
        .map(|(id, samples, raw)| {
            (
                samples,
                scale::DraftSeen {
                    id,
                    samples_json: raw,
                },
            )
        }))
}

/// `POST /zero`: the empty platform.
pub async fn zero(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
) -> Response {
    let Ok(Some((module, simulated))) = model(&state, &node, &component).await else {
        return gone();
    };
    // The unit fitted now, read first (fourth review P2): samples and the
    // write belong to it.
    let Ok(fitted) = scale::unit_now(state.db.pool(), &node, &component).await else {
        return storage_error();
    };
    // The draft as this request found it: the write goes only over it.
    let found = match seen(&state, &node, &component).await {
        Ok(f) => f,
        Err(_) => return storage_error(),
    };
    let (mean, sd, n, at) = match series(&state, &node, &component, fitted).await {
        Ok(Ok(v)) => v,
        Ok(Err(r)) => return r,
        Err(_) => return storage_error(),
    };
    match save_draft(
        &state,
        (&node, &component),
        fitted,
        found.as_ref().map(|(_, d)| d),
        "zero",
        json!({"mean": mean, "sd": sd, "n": n, "at": at}),
        (&module, simulated),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return draft_changed(),
        Err(_) => return storage_error(),
    }
    get(State(state), Path((node, component))).await
}

/// `POST /reference`: the known mass on the platform.
pub async fn reference(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
    Json(body): Json<Grams>,
) -> Response {
    let Ok(Some((module, simulated))) = model(&state, &node, &component).await else {
        return gone();
    };
    if !(body.grams.is_finite() && body.grams > 0.0 && body.grams <= 200_000.0) {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_reference",
            "a reference mass is above 0 and at most 200 kg",
        );
    }
    // The cell carries the platform too: a reference that overloads it
    // would damage it or calibrate a range it cannot hold.
    match scale::settings(state.db.pool(), &node, &component).await {
        Ok((s, ..)) if s.above_rated(body.grams) => {
            return error(
                StatusCode::BAD_REQUEST,
                "reference_above_rated",
                "the reference mass plus the platform is above the load cell's rated load",
            );
        }
        Ok(_) => {}
        Err(_) => return storage_error(),
    }
    let Ok(fitted) = scale::unit_now(state.db.pool(), &node, &component).await else {
        return storage_error();
    };
    // The zero checked here is the zero the reference is written beside: the
    // draft read now is the one the write must still find (review P2).
    let found = match seen(&state, &node, &component).await {
        Ok(Some((d, seen))) if d["zero"].is_object() => seen,
        Ok(_) => {
            return error(
                StatusCode::CONFLICT,
                "zero_first",
                "set the zero with the empty platform first",
            );
        }
        Err(_) => return storage_error(),
    };
    let (mean, sd, n, at) = match series(&state, &node, &component, fitted).await {
        Ok(Ok(v)) => v,
        Ok(Err(r)) => return r,
        Err(_) => return storage_error(),
    };
    match save_draft(
        &state,
        (&node, &component),
        fitted,
        Some(&found),
        "reference",
        json!({"mean": mean, "sd": sd, "n": n, "at": at, "grams": body.grams}),
        (&module, simulated),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return draft_changed(),
        Err(_) => return storage_error(),
    }
    get(State(state), Path((node, component))).await
}

/// `POST /accept`: saves the previewed calibration for this unit, with its
/// tare cleared and its fact recorded in one transaction.
pub async fn accept(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
    Json(body): Json<AcceptBody>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    let previewed = (body.calibration_id.as_str(), body.revision.as_str());
    match scale::accept_calibration(&state.db, &node, &component, previewed, now).await {
        Ok(_) => get(State(state), Path((node, component))).await,
        Err(scale::AcceptError::NoSeries) => error(
            StatusCode::CONFLICT,
            "no_series",
            "take the zero and the reference first",
        ),
        Err(scale::AcceptError::Invalid(problem)) => error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "calibration_invalid",
            "the series gives no usable factor",
            json!({"problem": problem}),
        ),
        Err(scale::AcceptError::Stale) => error(
            StatusCode::CONFLICT,
            "calibration_changed",
            "the series changed since the preview; check it again",
        ),
        Err(scale::AcceptError::Storage(_)) => storage_error(),
    }
}

/// Body of `POST /accept`: the draft and revision the preview showed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptBody {
    calibration_id: String,
    revision: String,
}

/// `DELETE /calibration`: drops the draft; accepted calibrations stay.
pub async fn discard(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    match sqlx::query("UPDATE component_calibrations SET state='discarded', updated_at=? WHERE node_id=? AND component_id=? AND kind='scale_factor' AND state='draft'").bind(now).bind(&node).bind(&component).execute(state.db.pool()).await {
        Ok(_) => get(State(state), Path((node, component))).await,
        Err(_) => storage_error(),
    }
}

/// The still mass of the last 90 s, with the calibration it came from.
async fn steady_now(
    state: &ApiState,
    node: &str,
    component: &str,
    tared: bool,
) -> Result<Result<(f64, f64, scale::Calibration), Response>, sqlx::Error> {
    let pool = state.db.pool();
    let Some(cal) = scale::calibration(pool, node, component).await? else {
        return Ok(Err(error(
            StatusCode::CONFLICT,
            "not_calibrated",
            "calibrate this scale first",
        )));
    };
    let now = state.clock.now().timestamp_millis();
    let unit = scale::unit(pool, node, component).await?;
    let (s, tare, _) = scale::settings(pool, node, component).await?;
    let tare = if tared {
        tare.filter(|(_, u)| *u == unit).map(|(g, _)| g)
    } else {
        None
    };
    let raws = scale::raws(pool, node, component, now - WINDOW_MS, 30).await?;
    let ms = scale::masses(&raws, &cal, &s, tare);
    Ok(match scale::steady(&ms, now - WINDOW_MS, now) {
        Some((mean, sd, n)) if n >= 3 => Ok((mean, sd, cal)),
        _ => Err(error(
            StatusCode::CONFLICT,
            "not_steady",
            "wait for at least three still readings",
        )),
    })
}

/// `POST /verify`: a known mass measured again with the accepted factor.
pub async fn verify(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
    Json(body): Json<Grams>,
) -> Response {
    if !(body.grams.is_finite() && body.grams > 0.0) {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_reference",
            "a check mass is above 0",
        );
    }
    let (gross, _, cal) = match steady_now(&state, &node, &component, false).await {
        Ok(Ok(v)) => v,
        Ok(Err(r)) => return r,
        Err(_) => return storage_error(),
    };
    let pool = state.db.pool();
    let now = state.clock.now().timestamp_millis();
    let tolerance = (3.0 * cal.noise_g)
        .max(body.grams * 0.01)
        .max(1.0 / cal.counts_per_gram.abs());
    let passed = (gross - body.grams).abs() <= tolerance;
    let unit = scale::unit(pool, &node, &component).await.unwrap_or(1);
    let entry = json!({"at": now, "expected_g": body.grams, "measured_g": gross, "tolerance_g": tolerance, "passed": passed});
    let _ = sqlx::query("UPDATE component_calibrations SET result_json=json_set(result_json,'$.verifications[#]',json(?)) WHERE calibration_id=(SELECT calibration_id FROM component_calibrations WHERE node_id=? AND component_id=? AND kind='scale_factor' AND state='accepted' AND unit=? ORDER BY updated_at DESC LIMIT 1)")
        .bind(entry.to_string()).bind(&node).bind(&component).bind(unit).execute(pool).await;
    let _ = crate::notify::record(
        pool,
        crate::notify::Fact::Component {
            kind: "scale.verified",
            node: &node,
            component: &component,
            severity: if passed { "info" } else { "warning" },
            correlation: None,
            data: entry.clone(),
            key: format!("scale-verify:{node}:{component}:{now}"),
        },
        now,
    )
    .await;
    Json(entry).into_response()
}

/// `POST /tare`: the current still mass becomes the zero of net readings.
/// Separate from calibration: it never changes the factor.
pub async fn tare(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
) -> Response {
    let (gross, _, _) = match steady_now(&state, &node, &component, false).await {
        Ok(Ok(v)) => v,
        Ok(Err(r)) => return r,
        Err(_) => return storage_error(),
    };
    let pool = state.db.pool();
    let now = state.clock.now().timestamp_millis();
    let unit = scale::unit(pool, &node, &component).await.unwrap_or(1);
    let done = sqlx::query("INSERT INTO scale_settings(node_id,component_id,tare_g,tare_unit,tared_at,updated_at) VALUES(?,?,?,?,?,?) ON CONFLICT(node_id,component_id) DO UPDATE SET tare_g=excluded.tare_g,tare_unit=excluded.tare_unit,tared_at=excluded.tared_at,updated_at=excluded.updated_at")
        .bind(&node).bind(&component).bind(gross).bind(unit).bind(now).bind(now).execute(pool).await;
    if done.is_err() {
        return storage_error();
    }
    let _ = crate::notify::record(
        pool,
        crate::notify::Fact::Component {
            kind: "scale.tared",
            node: &node,
            component: &component,
            severity: "info",
            correlation: None,
            data: json!({"tare_g": gross}),
            key: format!("scale-tare:{node}:{component}:{now}"),
        },
        now,
    )
    .await;
    get(State(state), Path((node, component))).await
}

/// `DELETE /tare`.
pub async fn untare(
    State(state): State<ApiState>,
    Path((node, component)): Path<(String, String)>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    match sqlx::query("UPDATE scale_settings SET tare_g=NULL,tare_unit=NULL,tared_at=NULL,updated_at=? WHERE node_id=? AND component_id=?").bind(now).bind(&node).bind(&component).execute(state.db.pool()).await {
        Ok(_) => get(State(state), Path((node, component))).await,
        Err(_) => storage_error(),
    }
}

/// The window of an analysis.
#[derive(Deserialize)]
pub struct Window {
    /// Hours back, 1 to 720.
    hours: Option<i64>,
}

/// `GET /reservoir` and `GET /plant`: the measured view for the role.
pub async fn analysis(
    State(state): State<ApiState>,
    Path((node, component, kind)): Path<(String, String, String)>,
    Query(w): Query<Window>,
) -> Response {
    let pool = state.db.pool();
    let now = state.clock.now().timestamp_millis();
    let hours = w.hours.unwrap_or(24).clamp(1, 720);
    let since = now - hours * 3_600_000;
    let out = async {
        let Some(cal) = scale::calibration(pool, &node, &component).await? else { return Ok::<_, sqlx::Error>(None) };
        let unit = scale::unit(pool, &node, &component).await?;
        let (s, tare, _) = scale::settings(pool, &node, &component).await?;
        let raws = scale::raws(pool, &node, &component, since, 5_000).await?;
        let ms = scale::masses(&raws, &cal, &s, tare.filter(|(_, u)| *u == unit).map(|(g, _)| g));
        Ok(Some(if kind == "reservoir" {
            let delivered: f64 = sqlx::query_scalar("SELECT coalesce(sum(json_extract(r.result_json,'$.delivered_ml')),0.0) FROM commands c JOIN command_results r USING(command_id) WHERE c.node_id=? AND c.kind IN ('water','calibrate') AND c.settled_at>=?")
                .bind(&node).bind(since).fetch_one(pool).await?;
            json!({"reservoir": scale::reservoir(&ms, &s, delivered), "estimate_note": "reported_ml are the Node's pump estimates, not a measurement"})
        } else {
            let doses: Vec<(i64, i64)> = sqlx::query_as("SELECT issued_at, settled_at FROM commands WHERE kind='water' AND settled_at IS NOT NULL AND issued_at>=? AND (plant_id=? OR (? IS NULL AND node_id=?)) ORDER BY issued_at")
                .bind(since).bind(&s.plant_id).bind(&s.plant_id).bind(&node).fetch_all(pool).await?;
            let soil: Vec<(i64, f64)> = match &s.plant_id {
                Some(p) => sqlx::query_as("SELECT m.received_at, m.value_num FROM measurements m JOIN sensor_bindings b ON b.node_id=m.node_id AND b.sensor_id=m.sensor_id AND b.kind=m.kind WHERE b.plant_id=? AND m.kind='soil_moisture' AND m.received_at>=? AND m.value_num IS NOT NULL ORDER BY m.received_at DESC LIMIT 300")
                    .bind(p).bind(since).fetch_all(pool).await?,
                None => Vec::new(),
            };
            json!({"plant": scale::plant(&ms, &doses), "soil_moisture": soil, "note": "mass lost is water leaving the pot by evaporation and through the plant together; it is not a transpiration measurement"})
        }))
    }
    .await;
    match out {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => error(
            StatusCode::CONFLICT,
            "not_calibrated",
            "calibrate this scale first",
        ),
        Err(_) => storage_error(),
    }
}

/// Filter of `GET /scales`.
#[derive(Deserialize)]
pub struct ListQuery {
    /// Only the scales that carry this plant.
    plant_id: Option<String>,
}

/// `GET /scales`: every scale the Nodes report, with role, plant and the
/// current mass, for the plant and dashboard pages.
pub async fn list(State(state): State<ApiState>, Query(q): Query<ListQuery>) -> Response {
    let found: Result<Vec<(String, String)>, _> = sqlx::query_as("SELECT n.node_id, json_extract(c.value,'$.sensor_id') FROM nodes n, json_each(CASE WHEN json_valid(n.sensors_json) THEN n.sensors_json ELSE '[]' END) c WHERE json_extract(c.value,'$.model') IN ('nau7802','kit0176') AND json_extract(c.value,'$.sensor_id') IS NOT NULL ORDER BY 1, 2")
        .fetch_all(state.db.pool()).await;
    let Ok(found) = found else {
        return storage_error();
    };
    let mut out = Vec::new();
    for (node, component) in found {
        let Ok((settings, _, _)) = scale::settings(state.db.pool(), &node, &component).await else {
            return storage_error();
        };
        if q.plant_id.is_some() && q.plant_id != settings.plant_id {
            continue;
        }
        let Ok(Some(v)) = view(&state, &node, &component).await else {
            continue;
        };
        out.push(json!({"node_id": node, "component_id": component, "role": settings.role, "plant_id": settings.plant_id, "quality": v["quality"], "calibrated": v["calibrated"], "mass": v["mass"]}));
    }
    Json(out).into_response()
}
