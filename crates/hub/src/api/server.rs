//! Axum assembly with bounded requests and explicit-origin CORS.
#![allow(missing_docs)]
use super::{
    ApiState, activity, annotations, audit, bindings, cameras, catalog, components, custom,
    firmware, grow_lights, hardware, health, intents, lights, measurement_policies,
    moisture_reference, names, node_config, nodes, offline_policy, overview, photos, plants,
    presets, profiles, rain, recommendation, scales, series, setup, storage, sync, watering,
    wiring,
};
use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
};
use std::time::Duration;

pub fn router(state: ApiState, origins: Vec<String>) -> Router {
    let cors_origins = std::sync::Arc::new(origins);
    let request_metrics = state.metrics.clone();
    hardware::started();
    let events = Router::new()
        .merge(crate::notify::routes())
        .route("/api/v1/event-types", get(annotations::types))
        .route("/api/v1/storage", get(storage::get))
        .route("/api/v1/energy", get(super::energy::overview))
        .route("/api/v1/energy/profiles", get(super::energy::profiles))
        .route("/api/v1/energy/batteries", get(super::energy::batteries))
        .route("/api/v1/energy/estimate", post(super::energy::estimate))
        .route("/api/v1/nodes/{id}/energy", get(super::energy::node))
        .route(
            "/api/v1/nodes/{id}/energy/profile",
            put(super::energy::put_profile),
        )
        .route(
            "/api/v1/nodes/{id}/energy/source",
            put(super::energy::put_source),
        )
        .route(
            "/api/v1/nodes/{id}/maintenance",
            post(super::energy::start_maintenance).delete(super::energy::end_maintenance),
        )
        .route("/api/v1/nodes/{id}/timeline", get(annotations::timeline))
        .route(
            "/api/v1/nodes/{id}/timeline/export",
            get(annotations::export),
        )
        .route(
            "/api/v1/nodes/{id}/annotations",
            post(annotations::create).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/annotations/{annotation_id}",
            get(annotations::get)
                .put(annotations::put)
                .delete(annotations::delete)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/power",
            put(node_config::put_power).options(annotations::preflight),
        )
        .route(
            "/api/v1/hub",
            get(names::get_hub)
                .patch(names::patch_hub)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}",
            get(nodes::get)
                .patch(names::patch_node)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/{component_id}",
            patch(names::patch_component).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/telemetry-interval",
            put(node_config::put_interval).options(annotations::preflight),
        )
        .route("/api/v1/hub/status", get(hardware::hub_status))
        .route("/api/v1/hardware/catalog", get(catalog::list))
        .route("/api/v1/hardware/catalog/{id}", get(catalog::get))
        .route("/api/v1/hardware/parts", get(catalog::parts))
        .route(
            "/api/v1/hardware/parts/{type}",
            put(catalog::put_part).layer(DefaultBodyLimit::max(catalog::MAX_DETAILS)),
        )
        .route("/api/v1/hardware/nodes", get(hardware::nodes))
        .route("/api/v1/hardware/nodes/{id}", get(hardware::node))
        .route("/api/v1/hardware/nodes/{id}/wiring", put(wiring::put))
        .route(
            "/api/v1/hardware/nodes/{id}/wiring/checked",
            post(wiring::checked),
        )
        .route("/api/v1/hardware/pictures", get(wiring::pictures))
        .route(
            "/api/v1/hardware/pictures/{type}",
            get(wiring::picture)
                .put(wiring::put_picture)
                .layer(DefaultBodyLimit::max(wiring::MAX_PICTURE)),
        )
        .route("/api/v1/nodes/{id}/commands", get(hardware::commands))
        // ------------------------------------------- firmware (M13-025, M13-027)
        .route(
            "/api/v1/firmware",
            get(firmware::list)
                .post(firmware::import)
                .layer(DefaultBodyLimit::max(
                    crate::firmware::MAX_PACKAGE_BYTES + 1,
                )),
        )
        .route("/api/v1/firmware/{id}", delete(firmware::delete))
        .route("/api/v1/nodes/{id}/firmware", get(firmware::node))
        .route(
            "/api/v1/nodes/{id}/firmware/update",
            post(firmware::update).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/firmware/rollback",
            post(firmware::rollback).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/firmware/cancel",
            post(firmware::cancel).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/diagnostics",
            get(firmware::diagnostics)
                .post(firmware::request_diagnostics)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/restart",
            post(firmware::restart).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/identify",
            post(firmware::identify).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/log-level",
            post(firmware::log_level).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/experimental",
            put(firmware::experimental).options(annotations::preflight),
        )
        // ------------------------------------------- owner's own (PRD 132)
        .route(
            "/api/v1/photos",
            get(photos::list)
                .post(photos::upload)
                .layer(DefaultBodyLimit::max(photos::MAX_UPLOAD))
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/photos/{id}",
            patch(photos::patch)
                .delete(photos::delete)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/photos/{id}/image",
            put(photos::replace)
                .layer(DefaultBodyLimit::max(photos::MAX_UPLOAD))
                .options(annotations::preflight),
        )
        .route("/api/v1/photos/{id}/{variant}", get(photos::file))
        .route(
            "/api/v1/species",
            get(custom::list_species)
                .post(custom::create_species)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/species/{id}",
            get(custom::get_species)
                .patch(custom::patch_species)
                .delete(custom::delete_species)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/plants/{id}/details",
            patch(custom::patch_plant_details).options(annotations::preflight),
        )
        .route(
            "/api/v1/hardware/models",
            get(custom::list_models)
                .post(custom::create_model)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/hardware/models/{id}",
            get(custom::get_model)
                .put(custom::put_model)
                .delete(custom::delete_model)
                .options(annotations::preflight),
        )
        .route("/api/v1/equipment/categories", get(custom::categories))
        .route(
            "/api/v1/equipment",
            get(custom::list_equipment)
                .post(custom::create_equipment)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/equipment/{id}",
            get(custom::get_equipment)
                .put(custom::put_equipment)
                .delete(custom::delete_equipment)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/hardware/nodes/{id}/layout",
            get(custom::get_layout)
                .put(custom::put_layout)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/plan",
            get(components::get)
                .put(components::put)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/plan/apply",
            post(components::apply).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/plan/rollback",
            post(components::rollback).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/plan/discard",
            post(components::discard).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/plan/suggest",
            post(setup::suggest).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/plan/history",
            get(setup::history),
        )
        .route(
            "/api/v1/nodes/{id}/components/plan/restore",
            post(setup::restore).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/plan/wiring",
            get(setup::wiring),
        )
        .route(
            "/api/v1/nodes/{id}/components/diagnostics",
            get(setup::diagnostics),
        )
        .route(
            "/api/v1/nodes/{id}/components/{component_id}/calibration",
            get(setup::calibration),
        )
        .route(
            "/api/v1/nodes/{id}/components/{component_id}/calibration/runs",
            post(setup::add_run)
                .delete(setup::discard_runs)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/components/{component_id}/calibration/accept",
            post(setup::accept).options(annotations::preflight),
        )
        // Scales (M16), owned by their feature module.
        .merge(scales::routes())
        .route(
            "/api/v1/nodes/{id}/components/{component_id}/replaced",
            post(setup::replaced).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/setup",
            get(setup::setup_get)
                .put(setup::setup_put)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/expected",
            get(setup::expected_list)
                .post(setup::expected_add)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/expected/{id}",
            delete(setup::expected_remove).options(annotations::preflight),
        )
        .route("/api/v1/hardware/boards", get(setup::boards_list))
        .route("/api/v1/hardware/boards/{id}", get(setup::board))
        .route(
            "/api/v1/nodes/{id}/components/{component_id}/service",
            put(components::take_out)
                .delete(components::put_back)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/cameras",
            get(cameras::list)
                .post(cameras::create)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/cameras/{id}",
            get(cameras::get)
                .put(cameras::put)
                .delete(cameras::delete)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/cameras/{id}/capture",
            post(cameras::capture).options(annotations::preflight),
        )
        .route(
            "/api/v1/cameras/{id}/check",
            post(cameras::check).options(annotations::preflight),
        )
        .route(
            "/api/v1/photo-settings",
            get(cameras::settings_get)
                .put(cameras::settings_put)
                .options(annotations::preflight),
        )
        .route("/api/v1/plants/{id}/diary", get(cameras::diary))
        .route(
            "/api/v1/plants/{id}/vision-report",
            get(cameras::vision_report_get)
                .post(cameras::vision_report)
                .options(annotations::preflight),
        )
        .route("/api/v1/grow-lights", get(grow_lights::list))
        .route(
            "/api/v1/grow-lights/{id}",
            get(grow_lights::get)
                .put(grow_lights::put)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/grow-lights/{id}/calibration",
            post(grow_lights::calibrate).options(annotations::preflight),
        )
        .route("/api/v1/grow-lights/{id}/stats", get(grow_lights::stats))
        .route(
            "/api/v1/plants/{id}/lighting",
            get(grow_lights::plant_get)
                .put(grow_lights::plant_put)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/energy/tariff",
            get(grow_lights::tariff_get)
                .put(grow_lights::tariff_put)
                .options(annotations::preflight),
        )
        .route("/api/v1/rain/gauges", get(rain::list))
        .route("/api/v1/rain/gauges/{node}/{sensor}", get(rain::history))
        .route(
            "/api/v1/plants/{id}/rain",
            get(rain::plant_get)
                .put(rain::plant_put)
                .options(annotations::preflight),
        )
        .route("/api/v1/activity", get(activity::list))
        .route("/api/v1/audit", get(audit::list));
    // Requests that act once per call. A repeated key answers from storage.
    let once = middleware::from_fn_with_state(state.clone(), audit::once);
    Router::new()
        .merge(events)
        .route(
            "/",
            get(|| async { axum::response::Html(include_str!("../ui/index.html")) }),
        )
        .route("/health/live", get(health::live))
        .route("/health/ready", get(health::ready))
        .route(
            "/metrics",
            get(|| async { rhizo_telemetry::render_prometheus() }),
        )
        .route("/api/v1/overview", get(overview::get))
        .route("/api/v1/nodes", get(nodes::list))
        .route("/api/v1/nodes/{id}/events", get(nodes::events))
        .route(
            "/api/v1/nodes/{id}/config",
            put(node_config::put).options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/pump/stop",
            post(node_config::stop_pump).options(annotations::preflight),
        )
        .route("/api/v1/nodes/{id}/lights", get(lights::list))
        .route(
            "/api/v1/nodes/{id}/lights/{actuator_id}",
            put(lights::set).options(annotations::preflight),
        )
        .route("/api/v1/nodes/{id}/environment", get(lights::environment))
        .route(
            "/api/v1/nodes/{id}/commands/tare",
            post(watering::tare)
                .layer(once.clone())
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/commands/calibrate",
            post(watering::calibrate)
                .layer(once.clone())
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/nodes/{id}/measurements/latest",
            get(nodes::latest_measurements),
        )
        .route(
            "/api/v1/nodes/{id}/measurements/history",
            get(nodes::soil_history),
        )
        .route(
            "/api/v1/nodes/{id}/measurements/series",
            get(series::series),
        )
        .route(
            "/api/v1/nodes/{id}/measurements/export",
            get(series::export),
        )
        .route("/api/v1/quarantined-messages", get(nodes::quarantined))
        .route("/api/v1/sync/status", get(sync::status))
        .route("/api/v1/sync/quarantined", get(sync::quarantined))
        // ------------------------------------------------------------ plants
        .route("/api/v1/plants", get(plants::list).post(plants::create))
        .route(
            "/api/v1/plants/{id}",
            get(plants::get).patch(plants::patch).delete(plants::delete),
        )
        .route(
            "/api/v1/plants/{id}/measurements",
            get(plants::measurements),
        )
        .route(
            "/api/v1/plants/{id}/watering-events",
            get(plants::watering_events),
        )
        .route("/api/v1/plants/{id}/events", get(plants::events))
        .route(
            "/api/v1/plants/{id}/recommendation",
            get(recommendation::get),
        )
        // The safety-critical endpoints. Every one of them reaches the pump
        // through `rhizo_domain::irrigation::evaluate`, and none of them accepts
        // an override, force, bypass, expedite, or wake parameter.
        .route(
            "/api/v1/plants/{id}/water",
            post(watering::water)
                .layer(once)
                .options(annotations::preflight),
        )
        .route(
            "/api/v1/plants/{id}/auto-watering/enable",
            post(watering::enable_auto),
        )
        .route(
            "/api/v1/plants/{id}/auto-watering/disable",
            post(watering::disable_auto),
        )
        .route(
            "/api/v1/plants/{id}/lockout/clear",
            post(watering::clear_lockout),
        )
        .route("/api/v1/commands/{id}", get(watering::get_command))
        .route("/api/v1/intents/{id}", get(intents::get))
        .route(
            "/api/v1/plants/{id}/apply-preset",
            post(plants::apply_preset),
        )
        // ---------------------------------------------------------- bindings
        .route(
            "/api/v1/plants/{id}/bindings/sensors",
            get(bindings::list_sensors).put(bindings::put_sensor),
        )
        .route(
            "/api/v1/plants/{id}/bindings/sensors/{binding_id}",
            delete(bindings::delete_sensor),
        )
        .route(
            "/api/v1/plants/{id}/bindings/actuator",
            get(bindings::get_actuator)
                .put(bindings::put_actuator)
                .delete(bindings::delete_actuator),
        )
        .route(
            "/api/v1/plants/{id}/moisture-reference",
            post(moisture_reference::record).delete(moisture_reference::clear),
        )
        // ------------------------------------------------ measurement policies
        .route(
            "/api/v1/plants/{id}/measurement-policies",
            get(measurement_policies::list),
        )
        .route(
            "/api/v1/plants/{id}/measurement-policies/{kind}",
            put(measurement_policies::put).delete(measurement_policies::delete),
        )
        // ---------------------------------------------------- offline policy
        .route(
            "/api/v1/plants/{id}/offline-policy",
            get(offline_policy::get).put(offline_policy::put),
        )
        .route(
            "/api/v1/plants/{id}/offline-policy/enable",
            post(offline_policy::enable),
        )
        .route(
            "/api/v1/plants/{id}/offline-policy/disable",
            post(offline_policy::disable),
        )
        // ---------------------------------------------------------- profiles
        .route(
            "/api/v1/profiles",
            get(profiles::list).post(profiles::create),
        )
        .route(
            "/api/v1/profiles/{id}",
            get(profiles::get).put(profiles::put),
        )
        // ----------------------------------------------------------- presets
        .route("/api/v1/presets", get(presets::list))
        .route("/api/v1/presets/{id}", get(presets::get))
        // Every write, wherever its route is: a page from another origin may
        // change nothing, and every attempt is recorded. Added last to first.
        .layer(middleware::from_fn_with_state(
            cors_origins.clone(),
            annotations::guard_origin,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), audit::record))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn(
            move |request: axum::extract::Request, next: middleware::Next| {
                let metrics = request_metrics.clone();
                async move {
                    let route = bounded_route(request.uri().path());
                    let started = std::time::Instant::now();
                    let response = next.run(request).await;
                    metrics
                        .http_duration
                        .with_label_values(&[route, response.status().as_str()])
                        .observe(started.elapsed().as_secs_f64());
                    response
                }
            },
        ))
        .layer(middleware::from_fn(
            move |request: axum::extract::Request, next: middleware::Next| {
                let allowed = cors_origins.clone();
                async move {
                    let origin = request.headers().get(header::ORIGIN).cloned();
                    let mut response: Response = next.run(request).await;
                    if let Some(origin) = origin
                        && allowed
                            .iter()
                            .any(|v| HeaderValue::from_str(v).ok().as_ref() == Some(&origin))
                    {
                        response
                            .headers_mut()
                            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
                        response.headers_mut().insert(
                            header::ACCESS_CONTROL_ALLOW_METHODS,
                            HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE"),
                        );
                    }
                    response
                }
            },
        ))
        .layer(middleware::from_fn(
            |request: axum::extract::Request, next: middleware::Next| async move {
                match tokio::time::timeout(Duration::from_secs(10), next.run(request)).await {
                    Ok(r) => r,
                    Err(_) => axum::http::StatusCode::REQUEST_TIMEOUT.into_response(),
                }
            },
        ))
        // Outermost: the request's arrival against the stop sequence, before
        // any other work, so a stop requested later wins over a pump
        // permission in this request however long it waits (review P1).
        .layer(middleware::from_fn_with_state(
            state.commander.clone(),
            |axum::extract::State(commander): axum::extract::State<
                crate::control::command::Commander,
            >,
             mut request: axum::extract::Request,
             next: middleware::Next| async move {
                request.extensions_mut().insert(commander.arrival());
                next.run(request).await
            },
        ))
        .with_state(state)
}

/// Collapses a request path to one of a fixed set of labels.
///
/// The label set is closed on purpose: a metric labelled with the raw path would
/// grow a new series per plant id, which is the cardinality explosion ADR-010
/// exists to prevent.
fn bounded_route(path: &str) -> &'static str {
    if path == "/" {
        "/"
    } else if path == "/api/v1/storage" {
        "/api/v1/storage"
    } else if path == "/api/v1/hub" {
        "/api/v1/hub"
    } else if path == "/api/v1/hub/status" {
        "/api/v1/hub/status"
    } else if path == "/api/v1/audit" || path == "/api/v1/activity" {
        "/api/v1/audit"
    } else if path.starts_with("/api/v1/hardware/catalog") {
        "/api/v1/hardware/catalog"
    } else if path == "/api/v1/hardware/nodes" {
        "/api/v1/hardware/nodes"
    } else if path.starts_with("/api/v1/hardware/pictures")
        || path.starts_with("/api/v1/hardware/parts")
        || path.contains("/wiring")
    {
        "/api/v1/hardware/wiring"
    } else if path.starts_with("/api/v1/hardware/nodes/") {
        "/api/v1/hardware/nodes/{id}"
    } else if path == "/api/v1/event-types" {
        "/api/v1/event-types"
    } else if path == "/api/v1/nodes" {
        "/api/v1/nodes"
    } else if path.contains("/timeline") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/timeline"
    } else if path.contains("/annotations") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/annotations"
    } else if path.ends_with("/events") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/events"
    } else if path.ends_with("/measurements/latest") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/measurements/latest"
    } else if path.ends_with("/measurements/history") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/measurements/history"
    } else if path.ends_with("/measurements/series") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/measurements/series"
    } else if path.ends_with("/measurements/export") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/measurements/export"
    } else if path.ends_with("/config") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/config"
    } else if path.ends_with("/telemetry-interval") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/telemetry-interval"
    } else if path.ends_with("/commands") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/commands"
    } else if path.ends_with("/power") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/power"
    } else if path.ends_with("/pump/stop") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/pump/stop"
    } else if path == "/api/v1/firmware" {
        "/api/v1/firmware"
    } else if path.starts_with("/api/v1/firmware/") {
        "/api/v1/firmware/{id}"
    } else if path.contains("/firmware") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/firmware"
    } else if path.ends_with("/diagnostics") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/diagnostics"
    } else if path.ends_with("/restart") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/restart"
    } else if path.ends_with("/identify") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/identify"
    } else if path.ends_with("/log-level") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/log-level"
    } else if path.ends_with("/experimental") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/experimental"
    } else if path.ends_with("/commands/tare") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/commands/tare"
    } else if path.ends_with("/commands/calibrate") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/commands/calibrate"
    } else if path.contains("/components/") && path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}/components/{component_id}"
    } else if path.starts_with("/api/v1/nodes/") {
        "/api/v1/nodes/{id}"
    } else if path == "/api/v1/plants" {
        "/api/v1/plants"
    } else if path.starts_with("/api/v1/plants/") {
        let tail = path.trim_start_matches("/api/v1/plants/");
        match tail.split_once('/').map(|(_, rest)| rest) {
            None => "/api/v1/plants/{id}",
            Some("measurements") => "/api/v1/plants/{id}/measurements",
            Some("watering-events") => "/api/v1/plants/{id}/watering-events",
            Some("events") => "/api/v1/plants/{id}/events",
            Some("recommendation") => "/api/v1/plants/{id}/recommendation",
            Some("water") => "/api/v1/plants/{id}/water",
            Some("moisture-reference") => "/api/v1/plants/{id}/moisture-reference",
            Some("apply-preset") => "/api/v1/plants/{id}/apply-preset",
            Some("auto-watering/enable" | "auto-watering/disable") => {
                "/api/v1/plants/{id}/auto-watering"
            }
            Some("lockout/clear") => "/api/v1/plants/{id}/lockout/clear",
            Some(rest) if rest.starts_with("bindings/actuator") => {
                "/api/v1/plants/{id}/bindings/actuator"
            }
            Some(rest) if rest.starts_with("bindings/sensors") => {
                "/api/v1/plants/{id}/bindings/sensors"
            }
            Some(rest) if rest.starts_with("measurement-policies") => {
                "/api/v1/plants/{id}/measurement-policies"
            }
            Some(rest) if rest.starts_with("offline-policy") => {
                "/api/v1/plants/{id}/offline-policy"
            }
            Some(_) => "unknown",
        }
    } else if path.starts_with("/api/v1/commands/") {
        "/api/v1/commands/{id}"
    } else if path.starts_with("/api/v1/intents/") {
        "/api/v1/intents/{id}"
    } else if path == "/api/v1/profiles" {
        "/api/v1/profiles"
    } else if path.starts_with("/api/v1/profiles/") {
        "/api/v1/profiles/{id}"
    } else if path == "/api/v1/presets" {
        "/api/v1/presets"
    } else if path.starts_with("/api/v1/presets/") {
        "/api/v1/presets/{id}"
    } else if path == "/health/live" {
        "/health/live"
    } else if path == "/health/ready" {
        "/health/ready"
    } else if path == "/metrics" {
        "/metrics"
    } else if path == "/api/v1/quarantined-messages" {
        "/api/v1/quarantined-messages"
    } else {
        "unknown"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt as _;

    async fn app(origins: Vec<String>) -> Router {
        let db = rhizo_storage::HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        // The fixture Node, with a NAU7802 scale for the scale routes.
        let mut status: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
        ))
        .unwrap();
        status["data"]["capabilities"]["sensors"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"sensor_id":"scale-0","point":"scale","kinds":["scale_raw","scale_spread"],"present":true,"healthy":true,"errors":0,"model":"nau7802","bus":"i2c","evidence":"responding"}));
        let e = rhizo_mqtt_contract::Envelope::from_json(status.to_string().as_bytes()).unwrap();
        rhizo_storage::repo::ingest::persist_status(&db, &e, 1_000)
            .await
            .unwrap();
        let metrics = crate::metrics::Metrics::new().unwrap();
        let clock = std::sync::Arc::new(rhizo_testkit::TestClock::new(
            chrono::DateTime::from_timestamp_millis(1_000).unwrap(),
        ));
        router(
            ApiState {
                db: db.clone(),
                metrics: metrics.clone(),
                clock: clock.clone(),
                commander: crate::control::command::Commander::new(
                    db,
                    clock,
                    std::sync::Arc::new(crate::control::transport::RecordingTransport::new()),
                    metrics,
                ),
                hub_id: "test-hub".to_owned(),
                time_scale: 1.0,
                detect_watering: false,
                retention: crate::config::RetentionConfig::default(),
            },
            origins,
        )
    }
    #[tokio::test]
    async fn nodes_shape_and_immutable_patch() {
        let app = app(vec![]).await;
        let response = app
            .clone()
            .oneshot(
                Request::get("/api/v1/nodes/node-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(value["node_id"], "node-01");
        assert!(value["capabilities"].is_array());
        let bad = app
            .oneshot(
                Request::patch("/api/v1/nodes/node-01")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"node_id":"other"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    /// MOD-08: a route family merged from its feature module sits under the
    /// same layers: a foreign page may not write, the body limit holds, and
    /// the route still answers.
    #[tokio::test]
    async fn merged_feature_routes_keep_the_shared_layers() {
        let app = app(vec!["http://allowed".to_owned()]).await;
        let tare = "/api/v1/nodes/node-01/scales/scale-0/tare";
        let foreign = app
            .clone()
            .oneshot(
                Request::post(tare)
                    .header(header::ORIGIN, "http://evil")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
        let huge = app
            .clone()
            .oneshot(
                Request::put("/api/v1/nodes/node-01/scales/scale-0")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(vec![b'x'; 70_000]))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(huge.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let list = app
            .clone()
            .oneshot(Request::get("/api/v1/scales").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(list.status(), StatusCode::OK);
        // MOD-08, the rest of the matrix for the extracted family.
        let send = |req: Request<Body>| {
            let app = app.clone();
            async move { app.oneshot(req).await.unwrap() }
        };
        // A method the family does not serve.
        let wrong = send(
            Request::delete("/api/v1/scales")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(wrong.status(), StatusCode::METHOD_NOT_ALLOWED);
        // An id no Node can have never reaches storage.
        let bad = send(
            Request::get("/api/v1/nodes/no%20de/scales/scale-0")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(bad.status().is_client_error(), "{}", bad.status());
        // A preflight from an allowed origin gets the exact origin back; a
        // foreign one gets none.
        let preflight = |origin: &'static str| {
            Request::options(tare)
                .header(header::ORIGIN, origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap()
        };
        let ok = send(preflight("http://allowed")).await;
        assert_eq!(
            ok.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "http://allowed"
        );
        let foreign = send(preflight("http://evil")).await;
        assert!(
            foreign
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
        // The same settings twice: the second write changes nothing more
        // (idempotent), and both answer alike.
        let put = || {
            Request::put("/api/v1/nodes/node-01/scales/scale-0")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"role":"generic","density":1.1,"stability_g":4.0}"#,
                ))
                .unwrap()
        };
        let read = || async {
            let r = send(
                Request::get("/api/v1/nodes/node-01/scales/scale-0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(r.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
                .await
                .unwrap();
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            (v["settings"].clone(), v["unit"].clone())
        };
        assert_eq!(
            send(put()).await.status(),
            StatusCode::OK,
            "the first write is saved"
        );
        let after_first = read().await;
        assert_eq!(after_first.0["density"], 1.1);
        assert_eq!(after_first.0["stability_g"], 4.0);
        assert_eq!(send(put()).await.status(), StatusCode::OK);
        assert_eq!(
            read().await,
            after_first,
            "the second write changes nothing"
        );
    }
    #[tokio::test]
    async fn cors_is_exact_and_body_is_bounded() {
        let app = app(vec!["http://allowed".to_owned()]).await;
        let denied = app
            .clone()
            .oneshot(
                Request::get("/api/v1/nodes")
                    .header(header::ORIGIN, "http://evil")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            denied
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
        let allowed = app
            .clone()
            .oneshot(
                Request::get("/api/v1/nodes")
                    .header(header::ORIGIN, "http://allowed")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            allowed.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "http://allowed"
        );
        let huge = app
            .oneshot(
                Request::patch("/api/v1/nodes/node-01")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(vec![b'x'; 70_000]))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(huge.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }
}
