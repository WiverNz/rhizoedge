//! Scales (M16, ADR-020, PRD 160): grams from raw counts, tare, stability,
//! reservoir and plant views, and the dose check.
//!
//! A Node with a NAU7802 reports raw counts (`scale_raw`) and the spread of
//! one burst (`scale_spread`). Everything with a unit of mass happens here,
//! with the calibration of *this physical scale* (component unit, M13-057):
//! a replaced load cell or amplifier has no calibration until it is
//! calibrated again, so no old factor is ever applied to new hardware.
//!
//! Measured mass, estimated volume and prediction stay apart: a gram here is
//! only ever a converted reading, never a pump estimate. A scale is never a
//! safety input and never a reason to water; the dose check is diagnostic.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Row as _, SqlitePool};

/// Readings this close to either rail of the 24-bit converter are an
/// overload or a wiring fault.
pub const RAIL: f64 = 8_388_607.0 - 64.0;

/// What a scale is under.
pub const ROLES: [&str; 5] = ["reservoir", "plant", "calibration", "dose", "generic"];

/// The accepted calibration of the scale's current physical unit.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Calibration {
    /// Raw reading with nothing on the platform.
    pub zero_raw: f64,
    /// Counts per gram (sign as the wiring gives it).
    pub counts_per_gram: f64,
    /// One-sigma noise of a reading, grams.
    pub noise_g: f64,
    /// Reference mass used, grams.
    pub reference_g: f64,
}

impl Calibration {
    /// Grams for a raw reading.
    #[must_use]
    pub fn grams(&self, raw: f64) -> f64 {
        (raw - self.zero_raw) / self.counts_per_gram
    }
    /// The smallest change this scale can tell from its noise: three sigma
    /// of two readings plus one count of resolution.
    #[must_use]
    pub fn min_detectable_g(&self) -> f64 {
        3.0 * self.noise_g * std::f64::consts::SQRT_2 + 1.0 / self.counts_per_gram.abs()
    }
}

/// Measuring modules the Hub treats as scales: they report `scale_raw`.
pub const MODELS: [&str; 2] = ["nau7802", "kit0176"];

/// Whether a catalog model is a scale's measuring module.
#[must_use]
pub fn is_scale_model(model: &str) -> bool {
    MODELS.contains(&model)
}

/// A load cell the Hub knows: its rated load from the vendor's page, and the
/// modules it goes on. A cell without a stated rating is entered as `other`
/// with the owner's own `rated_g`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct LoadCell {
    /// Catalog key.
    pub key: &'static str,
    /// Rated load, grams.
    pub rated_g: f64,
    /// Lowest input (E+ to E-) resistance by its datasheet, ohms; `None`
    /// when the vendor publishes none and it must be measured.
    pub input_ohm: Option<f64>,
    /// Lowest rated excitation, mV, when the datasheet gives one.
    pub min_excitation_mv: Option<u16>,
    /// Measuring modules it is wired to.
    pub modules: &'static [&'static str],
}

/// The load cells of the hardware catalog.
pub const LOAD_CELLS: [LoadCell; 4] = [
    // Adafruit 4540: "This is a 1 Kg Strain Gauge."
    LoadCell {
        key: "adafruit-4540",
        rated_g: 1_000.0,
        input_ohm: None,
        min_excitation_mv: None,
        modules: &["nau7802"],
    },
    // Adafruit 4541: "This is a 5 Kg Strain Gauge."
    LoadCell {
        key: "adafruit-4541",
        rated_g: 5_000.0,
        input_ohm: None,
        min_excitation_mv: None,
        modules: &["nau7802"],
    },
    // SparkFun SEN-14729 TAL220B: input 1000 ± 10 ohm (990 the lowest),
    // excitation 3-10 V (datasheet). The Adafruit cells publish neither.
    LoadCell {
        key: "sparkfun-tal220b",
        rated_g: 5_000.0,
        input_ohm: Some(990.0),
        min_excitation_mv: Some(3_000),
        modules: &["nau7802"],
    },
    // The 1 kg cell of the DFRobot KIT0176 ("Measuring Range: 1g-1000g").
    LoadCell {
        key: "kit0176-cell",
        rated_g: 1_000.0,
        input_ohm: None,
        min_excitation_mv: None,
        modules: &["kit0176"],
    },
];

/// The NAU7802's excitation limit (datasheet: LDO load at most 10 mA).
pub const EXCITATION_MAX_MA: f64 = 10.0;

/// Excitation current of the bridges on one NAU7802, mA, from the
/// excitation and each bridge's input resistance. `None` when a resistance
/// is unknown: the configuration then needs a measurement first.
#[must_use]
pub fn excitation_ma(excitation_mv: u16, bridges_ohm: &[Option<f64>]) -> Option<f64> {
    let conductance: f64 = bridges_ohm
        .iter()
        .map(|r| r.filter(|r| r.is_finite() && *r > 0.0).map(|r| 1.0 / r))
        .sum::<Option<f64>>()?;
    Some(f64::from(excitation_mv) * conductance)
}

/// The catalog entry of a load cell key.
#[must_use]
pub fn load_cell(key: &str) -> Option<&'static LoadCell> {
    LOAD_CELLS.iter().find(|c| c.key == key)
}

/// The settings of one scale.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// One of [`ROLES`].
    pub role: String,
    /// The plant a plant scale carries.
    pub plant_id: Option<String>,
    /// Empty container mass (reservoir, receiving container), grams.
    pub container_g: Option<f64>,
    /// Most water the container holds, grams.
    pub capacity_g: Option<f64>,
    /// Liquid density, g/ml. 1.0 for water; nutrient solution is denser.
    pub density: f64,
    /// Water below which the reservoir is reported low, grams.
    pub low_water_g: Option<f64>,
    /// Largest burst spread, grams, that still counts as a still reading.
    pub stability_g: f64,
    /// The load cell, a [`LOAD_CELLS`] key or `other`. A change makes the
    /// scale a new physical unit: no calibration carries over.
    pub load_cell: Option<String>,
    /// Rated load of an `other` cell, grams, from its own datasheet.
    pub rated_g: Option<f64>,
    /// The platform's own mass, grams: the cell carries it, the zero hides it.
    pub platform_g: Option<f64>,
}

impl Settings {
    /// Rejects values outside physical sense.
    #[must_use]
    pub fn valid(&self) -> bool {
        let pos =
            |v: Option<f64>| v.is_none_or(|v| v.is_finite() && (0.0..=1_000_000.0).contains(&v));
        ROLES.contains(&self.role.as_str())
            && self.density > 0.5
            && self.density < 2.0
            && self.stability_g > 0.0
            && self.stability_g <= 1_000.0
            && pos(self.container_g)
            && pos(self.capacity_g)
            && pos(self.low_water_g)
            && pos(self.platform_g)
            && self
                .rated_g
                .is_none_or(|r| r.is_finite() && r > 0.0 && r <= 1_000_000.0)
            && self
                .load_cell
                .as_deref()
                .is_none_or(|k| k == "other" || load_cell(k).is_some())
            && self
                .plant_id
                .as_ref()
                .is_none_or(|p| !p.is_empty() && p.len() <= 64)
    }
}

/// Settings and tare of a scale, with defaults for one never set up.
pub async fn settings(
    pool: &SqlitePool,
    node: &str,
    component: &str,
) -> sqlx::Result<(Settings, Option<(f64, i64)>, Option<(f64, i64)>)> {
    let row = sqlx::query("SELECT * FROM scale_settings WHERE node_id=? AND component_id=?")
        .bind(node)
        .bind(component)
        .fetch_optional(pool)
        .await?;
    Ok(match row {
        Some(r) => (
            Settings {
                role: r.get("role"),
                plant_id: r.get("plant_id"),
                container_g: r.get("container_g"),
                capacity_g: r.get("capacity_g"),
                density: r.get("density"),
                low_water_g: r.get("low_water_g"),
                stability_g: r.get("stability_g"),
                load_cell: r.get("load_cell"),
                rated_g: r.get("rated_g"),
                platform_g: r.get("platform_g"),
            },
            r.get::<Option<f64>, _>("tare_g")
                .zip(r.get::<Option<i64>, _>("tare_unit")),
            r.get::<Option<f64>, _>("last_stable_g")
                .zip(r.get::<Option<i64>, _>("last_stable_at")),
        ),
        None => (
            Settings {
                role: "generic".into(),
                density: 1.0,
                stability_g: 2.0,
                ..Settings::default()
            },
            None,
            None,
        ),
    })
}

impl Settings {
    /// Whether the load cell fits the measuring module.
    #[must_use]
    pub fn fits(&self, module: &str) -> bool {
        self.load_cell.as_deref().is_none_or(|k| {
            k == "other" || load_cell(k).is_some_and(|c| c.modules.contains(&module))
        })
    }

    /// Rated load of the load cell, grams, when known.
    #[must_use]
    pub fn rated(&self) -> Option<f64> {
        match self.load_cell.as_deref() {
            Some("other") | None => self.rated_g,
            Some(k) => load_cell(k).map(|c| c.rated_g),
        }
    }

    /// Whether a reading puts more on the cell than it is rated for: the
    /// gross mass plus the platform the zero hides.
    #[must_use]
    pub fn above_rated(&self, gross_g: f64) -> bool {
        self.rated()
            .is_some_and(|r| gross_g + self.platform_g.unwrap_or(0.0) > r)
    }
}

/// Records a new physical unit for a component: the old unit's calibration
/// and tare no longer apply. Used for a replaced module and a load cell
/// changed through the scale settings.
pub async fn new_unit(
    pool: &SqlitePool,
    node: &str,
    component: &str,
    model: Option<&str>,
    now: i64,
    note: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO component_units(node_id,component_id,unit,model,replaced_at,note) VALUES(?1,?2,2,?3,?4,?5)
         ON CONFLICT(node_id,component_id) DO UPDATE SET unit=unit+1, model=excluded.model, replaced_at=excluded.replaced_at, note=excluded.note",
    )
    .bind(node)
    .bind(component)
    .bind(model)
    .bind(now)
    .bind(note)
    .execute(pool)
    .await
    .map(|_| ())
}

/// The physical unit now in place (1 until a replacement).
pub async fn unit(pool: &SqlitePool, node: &str, component: &str) -> sqlx::Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT unit FROM component_units WHERE node_id=? AND component_id=?")
            .bind(node)
            .bind(component)
            .fetch_optional(pool)
            .await?
            .unwrap_or(1),
    )
}

/// Why a calibration was not accepted.
#[derive(Debug)]
pub enum AcceptError {
    /// No complete draft series for the current physical unit (none, already
    /// accepted, or taken on a unit since replaced).
    NoSeries,
    /// The series gives no usable factor.
    Invalid(&'static str),
    /// A required write failed; nothing was changed.
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for AcceptError {
    fn from(e: sqlx::Error) -> Self {
        Self::Storage(e)
    }
}

/// Accepts the draft calibration of a scale's current physical unit, all or
/// nothing (MOD-03): the factor, clearing the tare taken with the previous
/// factor, and the durable `scale.calibrated` fact commit together. The draft
/// and the unit are read inside the transaction, so a replacement or a newer
/// series between preview and acceptance is not accepted by mistake, and a
/// repeated acceptance finds no draft and records nothing twice. Delivery of
/// the fact stays with the observer, outside the transaction.
///
/// # Errors
///
/// [`AcceptError`]; on any error the database is unchanged.
pub async fn accept_calibration(
    db: &rhizo_storage::HubDb,
    node: &str,
    component: &str,
    now: i64,
) -> Result<Calibration, AcceptError> {
    let mut tx = db.pool().begin().await?;
    let unit: i64 =
        sqlx::query_scalar("SELECT unit FROM component_units WHERE node_id=? AND component_id=?")
            .bind(node)
            .bind(component)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(1);
    let draft: Option<(String, String)> = sqlx::query_as("SELECT calibration_id, samples_json FROM component_calibrations WHERE node_id=? AND component_id=? AND kind='scale_factor' AND state='draft' AND unit=? ORDER BY updated_at DESC LIMIT 1")
        .bind(node)
        .bind(component)
        .bind(unit)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((id, samples)) = draft else {
        return Err(AcceptError::NoSeries);
    };
    let d: Value = serde_json::from_str(&samples).unwrap_or_default();
    let series = (|| {
        Some((
            (d["zero"]["mean"].as_f64()?, d["zero"]["sd"].as_f64()?),
            (
                d["reference"]["mean"].as_f64()?,
                d["reference"]["sd"].as_f64()?,
            ),
            d["reference"]["grams"].as_f64()?,
        ))
    })();
    let Some((zero, reference, grams)) = series else {
        return Err(AcceptError::NoSeries);
    };
    let cal = compute(zero, reference, grams).map_err(AcceptError::Invalid)?;
    let result = json!({"zero_raw": cal.zero_raw, "counts_per_gram": cal.counts_per_gram, "noise_g": cal.noise_g, "reference_g": cal.reference_g, "verifications": []});
    let accepted = sqlx::query("UPDATE component_calibrations SET state='accepted', result_json=?, updated_at=? WHERE calibration_id=? AND state='draft'")
        .bind(result.to_string())
        .bind(now)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    if accepted.rows_affected() != 1 {
        return Err(AcceptError::NoSeries);
    }
    // A tare taken with the previous factor no longer means the same grams.
    sqlx::query("UPDATE scale_settings SET tare_g=NULL, tare_unit=NULL, tared_at=NULL WHERE node_id=? AND component_id=?")
        .bind(node)
        .bind(component)
        .execute(&mut *tx)
        .await?;
    crate::notify::record(
        &mut *tx,
        crate::notify::Fact::Component {
            kind: "scale.calibrated",
            node,
            component,
            severity: "info",
            correlation: Some(&id),
            data: json!({"reference_g": cal.reference_g, "noise_g": cal.noise_g, "resolution_g": 1.0 / cal.counts_per_gram.abs()}),
            key: format!("scale-cal:{id}"),
        },
        now,
    )
    .await?;
    tx.commit().await?;
    Ok(cal)
}

/// The accepted calibration of the current unit, if any.
pub async fn calibration(
    pool: &SqlitePool,
    node: &str,
    component: &str,
) -> sqlx::Result<Option<Calibration>> {
    let current = unit(pool, node, component).await?;
    let result: Option<String> = sqlx::query_scalar("SELECT result_json FROM component_calibrations WHERE node_id=? AND component_id=? AND kind='scale_factor' AND state='accepted' AND unit=? ORDER BY updated_at DESC LIMIT 1")
        .bind(node)
        .bind(component)
        .bind(current)
        .fetch_optional(pool)
        .await?
        .flatten();
    Ok(result
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| {
            Some(Calibration {
                zero_raw: v["zero_raw"].as_f64()?,
                counts_per_gram: v["counts_per_gram"].as_f64().filter(|c| c.abs() > 0.0)?,
                noise_g: v["noise_g"].as_f64().unwrap_or(0.0),
                reference_g: v["reference_g"].as_f64().unwrap_or(0.0),
            })
        }))
}

/// One burst as the Node reported it.
#[derive(Clone, Debug, PartialEq)]
pub struct Raw {
    /// When the Hub received it, Unix ms.
    pub at: i64,
    /// Mean raw counts, absent for a failed read.
    pub raw: Option<f64>,
    /// Burst spread, counts.
    pub spread: Option<f64>,
    /// Quality the Node gave.
    pub quality: String,
}

impl Raw {
    /// At a rail: overload or wiring fault.
    #[must_use]
    pub fn saturated(&self) -> bool {
        self.raw.is_some_and(|r| r.abs() >= RAIL)
    }
    /// A reading the Node could not take.
    #[must_use]
    pub fn fault(&self) -> bool {
        self.quality == "fault" || self.raw.is_none()
    }
}

/// Bursts of a scale since `since`, oldest first.
pub async fn raws(
    pool: &SqlitePool,
    node: &str,
    component: &str,
    since: i64,
    limit: i64,
) -> sqlx::Result<Vec<Raw>> {
    let rows = sqlx::query("SELECT received_at, max(CASE WHEN kind='scale_raw' THEN value_num END) raw, max(CASE WHEN kind='scale_spread' THEN value_num END) spread, max(CASE WHEN kind='scale_raw' THEN quality END) quality FROM (SELECT * FROM measurements WHERE node_id=? AND sensor_id=? AND kind IN ('scale_raw','scale_spread') AND origin='live' AND received_at>=? ORDER BY received_at DESC LIMIT ?) GROUP BY batch_id ORDER BY received_at")
        .bind(node)
        .bind(component)
        .bind(since)
        .bind(limit * 2)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| Raw {
            at: r.get("received_at"),
            raw: r.get("raw"),
            spread: r.get("spread"),
            quality: r
                .get::<Option<String>, _>("quality")
                .unwrap_or_else(|| "fault".into()),
        })
        .collect())
}

/// One reading in grams.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Mass {
    /// When the Hub received it, Unix ms.
    pub at: i64,
    /// Grams on the platform.
    pub gross_g: f64,
    /// Grams after this unit's tare.
    pub net_g: f64,
    /// Burst spread in grams.
    pub spread_g: f64,
    /// Whether the reading was still.
    pub stable: bool,
}

/// Grams of the readings that have them: calibrated, answered, not at a rail.
#[must_use]
pub fn masses(raws: &[Raw], cal: &Calibration, s: &Settings, tare: Option<f64>) -> Vec<Mass> {
    raws.iter()
        .filter(|r| !r.fault() && !r.saturated())
        .filter_map(|r| {
            let gross = cal.grams(r.raw?);
            let spread_g = r.spread.unwrap_or(0.0) / cal.counts_per_gram.abs();
            Some(Mass {
                at: r.at,
                gross_g: gross,
                net_g: gross - tare.unwrap_or(0.0),
                spread_g,
                stable: r.quality == "ok" && spread_g <= s.stability_g,
            })
        })
        .collect()
}

/// Mean, standard deviation and count of stable readings in `[from, to]`.
#[must_use]
pub fn steady(ms: &[Mass], from: i64, to: i64) -> Option<(f64, f64, usize)> {
    let inside: Vec<&Mass> = ms.iter().filter(|m| m.at >= from && m.at <= to).collect();
    let newest = inside.iter().rev().find(|m| m.stable)?;
    let tolerance = (newest.spread_g * 2.0).max(1.0);
    // The latest still run in the window: a load that changed inside it (a
    // reference put on, a pot moved) starts a new run.
    let v: Vec<f64> = inside
        .iter()
        .rev()
        .skip_while(|m| !m.stable)
        .map_while(|m| (m.stable && (m.net_g - newest.net_g).abs() <= tolerance).then_some(m.net_g))
        .collect();
    if v.len() < 2 {
        return None;
    }
    let n = v.len() as f64;
    let mean = v.iter().sum::<f64>() / n;
    let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    Some((mean, sd, v.len()))
}

/// Mean and spread of raw counts: the zero and reference of a calibration.
#[must_use]
pub fn raw_series(raws: &[Raw]) -> Option<(f64, f64, usize)> {
    let ok: Vec<&Raw> = raws
        .iter()
        .filter(|r| !r.fault() && !r.saturated() && r.quality == "ok")
        .collect();
    let newest = ok.last()?.raw?;
    let mut spreads: Vec<f64> = ok.iter().filter_map(|r| r.spread).collect();
    spreads.sort_by(f64::total_cmp);
    let tolerance = spreads
        .get(spreads.len() / 2)
        .copied()
        .unwrap_or(0.0)
        .mul_add(4.0, 64.0);
    // Only the latest still run: readings from before the load changed (the
    // empty platform before the reference went on) are not part of it.
    let v: Vec<f64> = ok
        .iter()
        .rev()
        .map_while(|r| r.raw.filter(|x| (x - newest).abs() <= tolerance))
        .collect();
    if v.len() < 3 {
        return None;
    }
    let n = v.len() as f64;
    let mean = v.iter().sum::<f64>() / n;
    let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    Some((mean, sd, v.len()))
}

/// A calibration from a zero and a reference series, or the reason not.
///
/// # Errors
/// `too_small` when the reference barely moves the reading, `noisy` when
/// the scale is not still enough for the reference used.
pub fn compute(
    zero: (f64, f64),
    reference: (f64, f64),
    grams: f64,
) -> Result<Calibration, &'static str> {
    if !(grams.is_finite() && grams > 0.0 && grams <= 200_000.0) {
        return Err("invalid_reference");
    }
    let delta = reference.0 - zero.0;
    let noise_counts = zero.1.max(reference.1);
    if delta.abs() < 500.0 || delta.abs() < 30.0 * noise_counts.max(1.0) {
        return Err("too_small");
    }
    let counts_per_gram = delta / grams;
    let noise_g = noise_counts / counts_per_gram.abs();
    if noise_g > grams * 0.02 {
        return Err("noisy");
    }
    Ok(Calibration {
        zero_raw: zero.0,
        counts_per_gram,
        noise_g,
        reference_g: grams,
    })
}

/// The outcome of one scale for one dose.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DoseCheck {
    /// confirmed, not_detected, inconclusive or unavailable.
    pub outcome: &'static str,
    /// Measured change, grams (sign: water delivered).
    pub measured_g: Option<f64>,
    /// The same at the configured density.
    pub measured_ml: Option<f64>,
    /// Smallest change this check can tell from noise.
    pub min_detectable_g: Option<f64>,
    /// Measured and estimated differ by more than 30 %.
    pub mismatch: bool,
    /// Why the outcome is not stronger.
    pub reason: Option<&'static str>,
}

/// What a scale's mass before and after says about a dose of `expected_ml`.
///
/// A reservoir scale can only show water *leaving* the reservoir, never
/// that it reached the plant; a plant or receiving-container scale shows it
/// arriving. Not enough evidence is `inconclusive` or `unavailable`, never
/// a success or a failure.
#[must_use]
pub fn check_dose(
    role: &str,
    cal: Option<&Calibration>,
    density: f64,
    before: Option<(f64, f64, usize)>,
    after: Option<(f64, f64, usize)>,
    expected_ml: f64,
) -> DoseCheck {
    let none = |outcome, reason| DoseCheck {
        outcome,
        measured_g: None,
        measured_ml: None,
        min_detectable_g: None,
        mismatch: false,
        reason: Some(reason),
    };
    let Some(cal) = cal else {
        return none("unavailable", "not_calibrated");
    };
    let (Some(b), Some(a)) = (before, after) else {
        return DoseCheck {
            min_detectable_g: Some(cal.min_detectable_g()),
            ..none("inconclusive", "not_steady")
        };
    };
    let floor = cal.min_detectable_g() + 2.0 * b.1.max(a.1);
    let change = if role == "reservoir" {
        b.0 - a.0
    } else {
        a.0 - b.0
    };
    let expected_g = expected_ml * density;
    let base = DoseCheck {
        outcome: "inconclusive",
        measured_g: Some(change),
        measured_ml: Some(change / density),
        min_detectable_g: Some(floor),
        mismatch: false,
        reason: None,
    };
    if expected_g < 2.0 * floor {
        return DoseCheck {
            reason: Some("below_resolution"),
            ..base
        };
    }
    if change >= 0.5 * expected_g {
        let mismatch = (change - expected_g).abs() > 0.3 * expected_g;
        return DoseCheck {
            outcome: "confirmed",
            mismatch,
            ..base
        };
    }
    if change < floor.max(0.2 * expected_g) {
        return DoseCheck {
            outcome: "not_detected",
            ..base
        };
    }
    DoseCheck {
        reason: Some("partial"),
        ..base
    }
}

/// Reservoir summary over a window: water, volume, use, rate, time to empty,
/// refills and loss the doses do not explain. Every gram is measured; the
/// time to empty is an estimate from the measured rate and says so.
#[must_use]
pub fn reservoir(ms: &[Mass], s: &Settings, delivered_ml: f64) -> Value {
    let stable: Vec<&Mass> = ms.iter().filter(|m| m.stable).collect();
    let water = |m: &Mass| m.net_g - s.container_g.unwrap_or(0.0);
    let Some(last) = stable.last() else {
        return json!({"available": false});
    };
    let step = s.capacity_g.map_or(50.0, |c| (c * 0.05).max(50.0));
    let (mut used, mut refills) = (0.0_f64, Vec::new());
    for w in stable.windows(2) {
        let d = water(w[1]) - water(w[0]);
        if d > step {
            refills.push(json!({"at": w[1].at, "added_g": d}));
        } else if d < 0.0 {
            used -= d;
        }
    }
    let hours = ((last.at - stable[0].at) as f64 / 3_600_000.0).max(0.0);
    let rate = (hours > 0.5).then_some(used / hours);
    let left = water(last).max(0.0);
    let unexplained = used - delivered_ml * s.density;
    json!({
        "available": true,
        "water_g": water(last),
        "volume_ml": water(last) / s.density,
        "fill_ratio": s.capacity_g.filter(|c| *c > 0.0).map(|c| water(last) / c),
        "used_g": used,
        "use_g_per_hour": rate,
        "hours_to_empty_estimate": rate.filter(|r| *r > 0.1).map(|r| left / r),
        "refills": refills,
        "delivered_ml_reported": delivered_ml,
        "unexplained_loss_g": unexplained,
        "unusual_loss": unexplained > s.capacity_g.map_or(100.0, |c| (c * 0.05).max(100.0)),
        "low": s.low_water_g.is_some_and(|l| water(last) < l),
        "at": last.at,
    })
}

/// Plant pot summary: mass history, change after each dose, loss rate
/// between doses, and large changes the doses do not explain. A loss of
/// mass is water leaving the pot, by evaporation and through the plant,
/// together; it is never presented as transpiration.
#[must_use]
pub fn plant(ms: &[Mass], doses: &[(i64, i64)]) -> Value {
    let stable: Vec<&Mass> = ms.iter().filter(|m| m.stable).collect();
    let near = |t: i64, after: bool| {
        let pick = stable.iter().filter(|m| {
            if after {
                m.at >= t + 30_000 && m.at <= t + 1_800_000
            } else {
                m.at <= t && m.at >= t - 1_800_000
            }
        });
        if after {
            pick.min_by_key(|m| m.at).copied()
        } else {
            pick.max_by_key(|m| m.at).copied()
        }
    };
    let after_doses: Vec<Value> = doses
        .iter()
        .filter_map(|(issued, settled)| {
            let (b, a) = (near(*issued, false)?, near(*settled, true)?);
            Some(json!({"issued_at": issued, "before_g": b.net_g, "after_g": a.net_g, "change_g": a.net_g - b.net_g}))
        })
        .collect();
    let mut losses = Vec::new();
    let mut changes = Vec::new();
    for w in stable.windows(2) {
        let d = w[1].net_g - w[0].net_g;
        let h = (w[1].at - w[0].at) as f64 / 3_600_000.0;
        // A dose issued between the two readings explains the step.
        let dosed = doses.iter().any(|(i, _)| *i > w[0].at && *i <= w[1].at);
        if d.abs() > 100.0 && !dosed {
            // Moved, soil added, a pot swapped, or growth over days: shown,
            // never guessed at.
            changes.push(json!({"at": w[1].at, "change_g": d}));
        } else if d < 0.0 && h > 0.0 && !dosed {
            losses.push(-d / h);
        }
    }
    losses.sort_by(f64::total_cmp);
    json!({
        "available": !stable.is_empty(),
        "mass_g": stable.last().map(|m| m.net_g),
        "after_doses": after_doses,
        "loss_g_per_hour_median": losses.get(losses.len() / 2),
        "unexplained_changes": changes,
        "series": stable.iter().map(|m| json!([m.at, m.net_g])).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn cal() -> Calibration {
        compute(
            (-12_480.0, 80.0),
            (-12_480.0 + 418.6 * 1_000.0, 85.0),
            1_000.0,
        )
        .unwrap()
    }

    #[test]
    fn calibration_from_zero_and_reference() {
        let c = cal();
        assert!((c.counts_per_gram - 418.6).abs() < 1e-9);
        assert!((c.grams(-12_480.0 + 418.6 * 250.0) - 250.0).abs() < 1e-9);
        assert!(c.noise_g < 0.25 && c.min_detectable_g() < 1.1);
        assert_eq!(compute((0.0, 10.0), (200.0, 10.0), 100.0), Err("too_small"));
        // Noise between 1/50 and 1/30 of the step: large enough to refuse.
        assert_eq!(
            compute((0.0, 30_000.0), (1_200_000.0, 30_000.0), 100.0).map(|_| ()),
            Err("noisy")
        );
        assert_eq!(
            compute((0.0, 1.0), (1e6, 1.0), -5.0).map(|_| ()),
            Err("invalid_reference")
        );
    }

    #[test]
    fn dose_outcomes_never_overclaim() {
        let c = cal();
        let steady = |g: f64| Some((g, 0.2, 5));
        assert_eq!(
            check_dose("dose", None, 1.0, steady(0.0), steady(40.0), 40.0).outcome,
            "unavailable"
        );
        assert_eq!(
            check_dose("dose", Some(&c), 1.0, None, steady(40.0), 40.0).outcome,
            "inconclusive"
        );
        let ok = check_dose("dose", Some(&c), 1.0, steady(100.0), steady(139.0), 40.0);
        assert_eq!((ok.outcome, ok.mismatch), ("confirmed", false));
        let low = check_dose("dose", Some(&c), 1.0, steady(100.0), steady(124.0), 40.0);
        assert_eq!((low.outcome, low.mismatch), ("confirmed", true));
        assert_eq!(
            check_dose(
                "plant",
                Some(&c),
                1.0,
                steady(1_900.0),
                steady(1_900.3),
                40.0
            )
            .outcome,
            "not_detected"
        );
        // A reservoir that went down shows water left it, in the other sign.
        assert_eq!(
            check_dose(
                "reservoir",
                Some(&c),
                1.0,
                steady(3_000.0),
                steady(2_960.5),
                40.0
            )
            .outcome,
            "confirmed"
        );
        // A dose below what this scale can resolve proves nothing either way.
        assert_eq!(
            check_dose("dose", Some(&c), 1.0, steady(0.0), steady(0.0), 1.0).reason,
            Some("below_resolution")
        );
    }

    #[test]
    fn reservoir_use_refill_and_unexplained_loss() {
        let s = Settings {
            role: "reservoir".into(),
            container_g: Some(500.0),
            capacity_g: Some(5_000.0),
            density: 1.0,
            stability_g: 2.0,
            low_water_g: Some(1_000.0),
            ..Settings::default()
        };
        let at = |h: i64, g: f64| Mass {
            at: h * 3_600_000,
            gross_g: g,
            net_g: g,
            spread_g: 0.5,
            stable: true,
        };
        let ms = [
            at(0, 4_500.0),
            at(1, 4_460.0),
            at(2, 4_420.0),
            at(3, 5_400.0),
            at(4, 1_200.0),
        ];
        let r = reservoir(&ms, &s, 80.0);
        assert_eq!(r["refills"].as_array().unwrap().len(), 1);
        assert_eq!(r["used_g"], 4_280.0);
        assert_eq!(r["unusual_loss"], true, "4.2 kg gone with 80 ml dosed");
        assert_eq!(r["low"], true);
        assert_eq!(r["volume_ml"], 700.0);
    }

    #[test]
    fn plant_mass_doses_losses_and_unexplained_steps() {
        let m = |min: i64, g: f64| Mass {
            at: min * 60_000,
            gross_g: g,
            net_g: g,
            spread_g: 0.5,
            stable: true,
        };
        let ms = [
            m(0, 2_000.0),
            m(60, 1_994.0),
            m(120, 1_988.0),
            m(125, 2_027.0),
            m(300, 2_400.0),
        ];
        let p = plant(&ms, &[(121 * 60_000, 122 * 60_000)]);
        assert_eq!(p["after_doses"][0]["change_g"], 39.0);
        assert_eq!(p["loss_g_per_hour_median"], 6.0);
        assert_eq!(p["unexplained_changes"].as_array().unwrap().len(), 1);
    }
}
