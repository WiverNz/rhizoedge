//! Preset catalogue endpoints (M5-017), PRD 050 §Preset endpoints.
//!
//! Read-only. The catalogue is compiled into the binary, so these handlers
//! perform no I/O at all - which is what makes creating a plant work on a site
//! that has been off the internet for a week.
#![allow(missing_docs)]
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_domain::preset::{
    MeasurementPreference, PlantPreset, ProvenancedValue, Toxicity, catalogue,
};
use serde::Deserialize;

use super::ApiState;
use super::support::error;

/// Renders a value with its provenance intact.
///
/// The UI needs the difference (M12-017), and it cannot show it if the API has
/// already flattened a Rhizo interpretation into something that looks like a
/// measured fact.
fn value_json(value: &ProvenancedValue) -> serde_json::Value {
    match value {
        ProvenancedValue::SourceFact {
            value,
            units,
            source_ref,
        } => serde_json::json!({
            "value": value,
            "provenance": "source_fact",
            "units": units,
            "source_ref": source_ref,
        }),
        ProvenancedValue::RhizoDefault {
            value,
            derived_from,
        } => serde_json::json!({
            "value": value,
            "provenance": "rhizo_default",
            "derived_from": derived_from,
        }),
    }
}

fn preference_json(preference: &MeasurementPreference) -> serde_json::Value {
    serde_json::json!({
        "kind": preference.kind.as_str(),
        "target_low": preference.target_low.as_ref().map(value_json),
        "target_high": preference.target_high.as_ref().map(value_json),
        "warning_low": preference.warning_low.as_ref().map(value_json),
        "warning_high": preference.warning_high.as_ref().map(value_json),
        "critical_low": preference.critical_low.as_ref().map(value_json),
        "critical_high": preference.critical_high.as_ref().map(value_json),
    })
}

fn summary_json(preset: &PlantPreset) -> serde_json::Value {
    serde_json::json!({
        "preset_id": preset.preset_id,
        "display_name": preset.display_name,
        "names": preset.names,
        "scientific_name": preset.scientific_name,
        "synonyms": preset.synonyms,
        "dose_class": preset.dose_class,
        "cooldown_class": preset.cooldown_class,
        "kinds": preset.measurements.iter().map(|m| m.kind.as_str()).collect::<Vec<_>>(),
        "pets": preset.pets,
    })
}

fn detail_json(preset: &PlantPreset) -> serde_json::Value {
    let mut value = summary_json(preset);
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "provenance".to_owned(),
            serde_json::json!({
                "source": preset.source,
                "source_ref": preset.source_ref,
                "license": preset.license,
                "retrieved_at": preset.retrieved_at,
            }),
        );
        object.insert("care".to_owned(), serde_json::json!(preset.care));
        object.insert("sources".to_owned(), serde_json::json!(preset.sources));
        // The scales its light categories are read on, so the interface and a
        // lighting model can turn "low" into a figure.
        let scales: Vec<_> = catalogue::catalogue()
            .light_scales
            .iter()
            .filter(|scale| preset.care.iter().any(|c| c.source == scale.id))
            .collect();
        object.insert("light_scales".to_owned(), serde_json::json!(scales));
        object.insert(
            "measurements".to_owned(),
            serde_json::Value::Array(preset.measurements.iter().map(preference_json).collect()),
        );
    }
    value
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: Option<String>,
    /// `cats`, `dogs` or `cats,dogs`: only entries a source lists as non-toxic
    /// to each. Unknown toxicity is left out, never taken as safe.
    safe_for: Option<String>,
}

/// Whether a source lists the entry as non-toxic to every animal asked for.
fn safe_for(preset: &PlantPreset, animals: &str) -> Result<bool, String> {
    let mut safe = true;
    for animal in animals.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        let toxicity = match animal {
            "cats" => preset.pets.cats,
            "dogs" => preset.pets.dogs,
            other => return Err(other.to_owned()),
        };
        safe &= toxicity == Toxicity::NonToxic;
    }
    Ok(safe)
}

pub async fn list(State(_): State<ApiState>, Query(query): Query<SearchQuery>) -> Response {
    let mut found = catalogue::search(query.q.as_deref().unwrap_or(""));
    if let Some(animals) = query.safe_for.as_deref() {
        let mut kept = Vec::new();
        for preset in found {
            match safe_for(preset, animals) {
                Ok(true) => kept.push(preset),
                Ok(false) => {}
                Err(_) => {
                    return error(
                        StatusCode::BAD_REQUEST,
                        "invalid_safe_for",
                        "safe_for takes cats, dogs or both, separated by a comma",
                    );
                }
            }
        }
        found = kept;
    }
    Json(serde_json::json!({
        "catalogue_version": catalogue::catalogue().catalogue_version,
        "presets": found.iter().map(|p| summary_json(p)).collect::<Vec<_>>(),
    }))
    .into_response()
}

pub async fn get(State(_): State<ApiState>, Path(id): Path<String>) -> Response {
    match catalogue::get(&id) {
        Some(preset) => Json(detail_json(preset)).into_response(),
        None => error(
            StatusCode::NOT_FOUND,
            "preset_not_found",
            "no such entry in the embedded catalogue",
        ),
    }
}
