//! Plant Vision Provider (PRD 200 F-200-19, M13-040): advice from pictures
//! and history, **never a diagnosis and never an action**.
//!
//! A provider receives data only: small copies of a plant's pictures and a
//! summary of its sensor history. It gets no database, no commander and no
//! transport, so it cannot change watering or lighting by construction. Its
//! report says what it saw, how sure it is and what evidence it used.
//!
//! [`MockProvider`] is local and deterministic: colour and size of the green
//! area, compared over time, plus context from the history. It is the default
//! in tests and in the demo and needs no paid service. An external provider
//! must say so ([`VisionProvider::external`]) and is refused unless the owner
//! allowed outside analysis (`photo_settings.external_ai_allowed`).
use serde::Serialize;

/// One picture for analysis, already reduced to a small RGB copy of the
/// plant's region.
#[derive(Clone, Debug)]
pub struct Picture {
    /// When it was taken, Unix ms.
    pub taken_at_ms: i64,
    /// Pixels.
    pub image: image::RgbImage,
}

/// What the sensors said over the period, summarised.
#[derive(Clone, Debug, Default, Serialize)]
pub struct History {
    /// Lowest soil moisture, percent.
    pub moisture_min: Option<f64>,
    /// Mean soil moisture, percent.
    pub moisture_mean: Option<f64>,
    /// Mean soil temperature, °C.
    pub temperature_mean: Option<f64>,
    /// Mean conductivity.
    pub ec_mean: Option<f64>,
    /// Mean illuminance, lux.
    pub lux_mean: Option<f64>,
    /// Waterings in the period.
    pub waterings: u32,
    /// Grow-light minutes in the period.
    pub lamp_minutes: u32,
    /// Mean air temperature, °C, when a sensor exists.
    pub air_temperature_mean: Option<f64>,
    /// Mean air humidity, percent, when a sensor exists.
    pub air_humidity_mean: Option<f64>,
}

/// One observation.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Observation {
    /// `colour_change`, `yellowing`, `darkening`, `wilting`, `growth`,
    /// `damage`, `light_stress`, `no_change`.
    pub kind: &'static str,
    /// Plain words.
    pub text: String,
    /// 0 to 1. Never 1: a picture cannot confirm a cause.
    pub confidence: f32,
    /// What it rests on.
    pub evidence: Vec<String>,
}

/// A report. `advisory` is always true.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    /// Provider name.
    pub provider: String,
    /// Always true: advice, not a diagnosis.
    pub advisory: bool,
    /// Observations.
    pub observations: Vec<Observation>,
    /// Things worth a look, in plain words.
    pub warnings: Vec<String>,
    /// Overall confidence 0 to 1.
    pub confidence: f32,
    /// Pictures used.
    pub pictures: usize,
}

/// A source of plant advice.
pub trait VisionProvider: Send + Sync {
    /// Name shown with each report.
    fn name(&self) -> &'static str;
    /// Whether pictures leave the Hub.
    fn external(&self) -> bool;
    /// Analyses pictures oldest first. Returns `None` when there is too
    /// little to say anything.
    fn analyze(&self, pictures: &[Picture], history: &History) -> Option<Report>;
}

/// Per-picture measures the mock uses.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Measures {
    green_fraction: f64,
    yellow_fraction: f64,
    brown_fraction: f64,
    brightness: f64,
}

fn measures(img: &image::RgbImage) -> Measures {
    let n = f64::from(img.width() * img.height()).max(1.0);
    let (mut green, mut yellow, mut brown, mut light) = (0.0, 0.0, 0.0, 0.0);
    for p in img.pixels() {
        let [r, g, b] = p.0.map(f64::from);
        light += (r + g + b) / 3.0;
        if g > r * 1.1 && g > b * 1.1 && g > 40.0 {
            green += 1.0;
        } else if r > 120.0 && g > 100.0 && b < 0.6 * g && (r - g).abs() < 60.0 {
            yellow += 1.0;
        } else if r > g && g > b && r < 140.0 && r > 50.0 {
            brown += 1.0;
        }
    }
    Measures {
        green_fraction: green / n,
        yellow_fraction: yellow / n,
        brown_fraction: brown / n,
        brightness: light / n,
    }
}

/// The local, deterministic provider.
#[derive(Clone, Copy, Debug, Default)]
pub struct MockProvider;

impl VisionProvider for MockProvider {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn external(&self) -> bool {
        false
    }

    fn analyze(&self, pictures: &[Picture], history: &History) -> Option<Report> {
        let first = pictures.first()?;
        let last = pictures.last()?;
        let a = measures(&first.image);
        let b = measures(&last.image);
        let days = ((last.taken_at_ms - first.taken_at_ms) as f64 / 86_400_000.0).max(0.0);
        let mut observations = Vec::new();
        let mut warnings = Vec::new();
        let evidence = |extra: &str| {
            vec![
                format!("{} pictures over {days:.1} days", pictures.len()),
                extra.to_owned(),
            ]
        };
        if pictures.len() >= 2 && a.green_fraction > 0.01 {
            let growth = b.green_fraction / a.green_fraction - 1.0;
            if growth > 0.08 {
                observations.push(Observation {
                    kind: "growth",
                    text: format!("The green area grew by about {:.0} %.", growth * 100.0),
                    confidence: 0.5,
                    evidence: evidence("green pixel share in the plant region"),
                });
            } else if growth < -0.12 {
                observations.push(Observation {
                    kind: "wilting",
                    text: format!(
                        "The green area shrank by about {:.0} %; leaves may be drooping or lost.",
                        -growth * 100.0
                    ),
                    confidence: 0.35,
                    evidence: evidence("green pixel share in the plant region"),
                });
            } else {
                observations.push(Observation {
                    kind: "no_change",
                    text: "No clear change in size or colour.".into(),
                    confidence: 0.4,
                    evidence: evidence("green pixel share in the plant region"),
                });
            }
        }
        if b.yellow_fraction > a.yellow_fraction + 0.03 {
            observations.push(Observation {
                kind: "yellowing",
                text: "More yellow than in the first picture.".into(),
                confidence: 0.3,
                evidence: evidence("yellow pixel share"),
            });
        }
        if b.brown_fraction > a.brown_fraction + 0.03 {
            observations.push(Observation {
                kind: "darkening",
                text: "More brown or dark areas than in the first picture.".into(),
                confidence: 0.3,
                evidence: evidence("brown pixel share"),
            });
        }
        if (b.brightness - a.brightness).abs() > 40.0 {
            warnings.push(
                "The pictures differ much in brightness; colour comparisons are less reliable."
                    .into(),
            );
        }
        if observations.iter().any(|o| o.kind == "wilting")
            && history.moisture_min.is_some_and(|m| m < 20.0)
        {
            warnings.push(format!(
                "Soil moisture fell to {:.0} % in this period; look at the watering.",
                history.moisture_min.unwrap_or_default()
            ));
        }
        if observations.iter().any(|o| o.kind == "yellowing") && history.lamp_minutes > 16 * 60 * 7
        {
            observations.push(Observation {
                kind: "light_stress",
                text: "Yellowing with long lamp hours: possibly too much light.".into(),
                confidence: 0.2,
                evidence: vec![format!("{} lamp minutes", history.lamp_minutes)],
            });
        }
        let confidence = observations
            .iter()
            .map(|o| o.confidence)
            .fold(0.0_f32, f32::max)
            .min(0.6);
        Some(Report {
            provider: self.name().into(),
            advisory: true,
            observations,
            warnings,
            confidence,
            pictures: pictures.len(),
        })
    }
}

/// Runs a provider, refusing an external one without the owner's consent.
///
/// # Errors
/// `external_not_allowed` when the provider sends pictures away and the owner
/// did not agree.
pub fn run(
    provider: &dyn VisionProvider,
    external_allowed: bool,
    pictures: &[Picture],
    history: &History,
) -> Result<Option<Report>, &'static str> {
    if provider.external() && !external_allowed {
        return Err("external_not_allowed");
    }
    Ok(provider.analyze(pictures, history))
}

/// Gathers a plant's last `days` of pictures (thumbnails, oldest first) and
/// a summary of its history, then runs the mock provider and stores the
/// report for the day. On demand only: nothing here runs by itself.
///
/// # Errors
/// On a storage failure; `Ok(None)` when there are no pictures.
pub async fn report_for(
    db: &rhizo_storage::HubDb,
    plant_id: &str,
    now_ms: i64,
    days: i64,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    use sqlx::Row;
    let from = now_ms - days * 86_400_000;
    let rows = sqlx::query(
        "SELECT p.taken_at, d.bytes FROM photos p JOIN photo_data d ON d.photo_id=p.photo_id AND d.variant='thumb' WHERE p.subject_kind='plant' AND p.subject_id=? AND p.taken_at>=? ORDER BY p.taken_at",
    )
    .bind(plant_id)
    .bind(from)
    .fetch_all(db.pool())
    .await?;
    let pictures: Vec<Picture> = rows
        .iter()
        .filter_map(|r| {
            let bytes: Vec<u8> = r.get("bytes");
            let image = image::load_from_memory(&bytes).ok()?.to_rgb8();
            Some(Picture {
                taken_at_ms: r.get("taken_at"),
                image,
            })
        })
        .collect();
    let stat = |kind: &'static str| async move {
        sqlx::query_as::<_, (Option<f64>, Option<f64>)>(
            "SELECT MIN(m.value_num), AVG(m.value_num) FROM measurements m JOIN sensor_bindings b ON b.node_id=m.node_id AND b.sensor_id=m.sensor_id WHERE b.plant_id=? AND m.kind=? AND m.received_at>=? AND m.quality='ok'",
        )
        .bind(plant_id)
        .bind(kind)
        .bind(from)
        .fetch_one(db.pool())
        .await
    };
    let (moisture_min, moisture_mean) = stat("soil_moisture").await?;
    let (_, temperature_mean) = stat("soil_temperature").await?;
    let (_, ec_mean) = stat("soil_ec").await?;
    let (_, lux_mean) = stat("illuminance").await?;
    let (_, air_temperature_mean) = stat("air_temperature").await?;
    let (_, air_humidity_mean) = stat("air_humidity").await?;
    let waterings: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM watering_events WHERE plant_id=? AND started_at>=?",
    )
    .bind(plant_id)
    .bind(from)
    .fetch_one(db.pool())
    .await?;
    let history = History {
        moisture_min,
        moisture_mean,
        temperature_mean,
        ec_mean,
        lux_mean,
        waterings: u32::try_from(waterings).unwrap_or(u32::MAX),
        lamp_minutes: 0,
        air_temperature_mean,
        air_humidity_mean,
    };
    let external: bool = sqlx::query_scalar::<_, i64>(
        "SELECT external_ai_allowed FROM photo_settings WHERE singleton=1",
    )
    .fetch_optional(db.pool())
    .await?
    .unwrap_or(0)
        == 1;
    let Ok(Some(report)) = run(&MockProvider, external, &pictures, &history) else {
        return Ok(None);
    };
    let day = chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let value = serde_json::json!({
        "plant_id": plant_id,
        "day": day,
        "report": report,
        "history": history,
        "notice": "Advice from picture comparison, not a diagnosis. It changes no setting.",
    });
    sqlx::query("INSERT INTO vision_reports(report_id,plant_id,day,provider,created_at,report) VALUES(?,?,?,?,?,?) ON CONFLICT(plant_id,day,provider) DO UPDATE SET report=excluded.report, created_at=excluded.created_at")
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(plant_id)
        .bind(&day)
        .bind(MockProvider.name())
        .bind(now_ms)
        .bind(value.to_string())
        .execute(db.pool())
        .await?;
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plant(green_rows: u32, yellow: bool) -> image::RgbImage {
        image::RgbImage::from_fn(100, 100, |_, y| {
            if y < green_rows {
                if yellow && y % 3 == 0 {
                    image::Rgb([200, 180, 40])
                } else {
                    image::Rgb([50, 160, 60])
                }
            } else {
                image::Rgb([220, 220, 220])
            }
        })
    }

    #[test]
    fn growth_is_seen_and_reported_as_advice_only() {
        let pics = [
            Picture {
                taken_at_ms: 0,
                image: plant(30, false),
            },
            Picture {
                taken_at_ms: 7 * 86_400_000,
                image: plant(45, false),
            },
        ];
        let r = run(&MockProvider, false, &pics, &History::default())
            .unwrap()
            .unwrap();
        assert!(r.advisory);
        assert_eq!(r.observations[0].kind, "growth");
        assert!(r.confidence < 1.0);
    }

    #[test]
    fn shrinking_with_dry_soil_raises_a_watering_hint_but_no_action() {
        let pics = [
            Picture {
                taken_at_ms: 0,
                image: plant(50, false),
            },
            Picture {
                taken_at_ms: 86_400_000,
                image: plant(30, true),
            },
        ];
        let h = History {
            moisture_min: Some(12.0),
            ..History::default()
        };
        let r = MockProvider.analyze(&pics, &h).unwrap();
        assert!(r.observations.iter().any(|o| o.kind == "wilting"));
        assert!(r.observations.iter().any(|o| o.kind == "yellowing"));
        assert!(r.warnings.iter().any(|w| w.contains("watering")));
    }

    #[test]
    fn an_external_provider_needs_consent() {
        struct Outside;
        impl VisionProvider for Outside {
            fn name(&self) -> &'static str {
                "outside"
            }
            fn external(&self) -> bool {
                true
            }
            fn analyze(&self, _: &[Picture], _: &History) -> Option<Report> {
                None
            }
        }
        assert_eq!(
            run(&Outside, false, &[], &History::default()).unwrap_err(),
            "external_not_allowed"
        );
        assert!(run(&Outside, true, &[], &History::default()).is_ok());
    }
}
