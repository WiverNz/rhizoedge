//! Pure helpers of the rain views (PRD 190), testable on the host.
use serde_json::{Value, json};

/// Where a plant can stand, in the Hub's words.
pub const LOCATIONS: [&str; 6] = [
    "indoor",
    "outdoor",
    "balcony_exposed",
    "balcony_protected",
    "greenhouse",
    "custom",
];

/// Whether rain reaches a plant here, when the owner has not said.
#[must_use]
pub fn rain_by_default(location: &str) -> bool {
    matches!(location, "outdoor" | "balcony_exposed")
}

/// The PUT body for a plant's rain settings, or the field that is wrong.
pub fn rain_body(
    location: &str,
    receives: bool,
    gauge: &str,
    numbers: &[(&'static str, String)],
) -> Result<Value, &'static str> {
    let mut body = json!({"location": location, "receives_rain": receives});
    if let Some((node, sensor)) = gauge.split_once('/') {
        body["gauge"] = json!({"node_id": node, "sensor_id": sensor});
    }
    for (key, text) in numbers {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let n: i64 = text.parse().map_err(|_| *key)?;
        body[*key] = json!(n);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_carries_only_what_was_typed() {
        let body = rain_body(
            "outdoor",
            true,
            "node-1/rain-0",
            &[
                ("pause_after_minutes", "120".into()),
                ("min_tips", String::new()),
            ],
        )
        .unwrap();
        assert_eq!(body["gauge"]["sensor_id"], "rain-0");
        assert_eq!(body["pause_after_minutes"], 120);
        assert!(body.get("min_tips").is_none());
        assert_eq!(
            rain_body("outdoor", true, "", &[("min_tips", "two".into())]),
            Err("min_tips")
        );
        assert!(
            rain_body("indoor", false, "", &[])
                .unwrap()
                .get("gauge")
                .is_none()
        );
        assert!(rain_by_default("balcony_exposed") && !rain_by_default("greenhouse"));
    }
}
