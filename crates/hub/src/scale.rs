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
pub use rhizo_domain::scale::{
    Calibration, DoseCheck, EXCITATION_MAX_MA, Mass, RAIL, Raw, check_dose, compute, excitation_ma,
    raw_series, steady,
};
use rhizo_storage::BeginWrite as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Row as _, SqlitePool};

/// Grams of the readings that have them, still by this scale's settings
/// ([`rhizo_domain::scale::masses`]).
#[must_use]
pub fn masses(raws: &[Raw], cal: &Calibration, s: &Settings, tare: Option<f64>) -> Vec<Mass> {
    rhizo_domain::scale::masses(raws, cal, s.stability_g, tare)
}

/// What a scale is under.
pub const ROLES: [&str; 5] = ["reservoir", "plant", "calibration", "dose", "generic"];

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
pub const LOAD_CELLS: &[LoadCell] = &[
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

/// The catalog entry of a load cell key.
#[must_use]
pub fn load_cell(key: &str) -> Option<&'static LoadCell> {
    load_cell_in(LOAD_CELLS, key)
}

/// [`load_cell`] in `table` (MOD-06: the code takes any table, so a new row
/// is all a new cell needs; `extension_tests` adds one).
#[must_use]
pub fn load_cell_in<'a>(table: &'a [LoadCell], key: &str) -> Option<&'a LoadCell> {
    table.iter().find(|c| c.key == key)
}

/// The cells of `table` that go on `module`, as setup and calibration offer
/// them.
#[must_use]
pub fn cells_for<'a>(table: &'a [LoadCell], module: &str) -> Vec<&'a LoadCell> {
    table
        .iter()
        .filter(|c| c.modules.contains(&module))
        .collect()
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
pub async fn new_unit<'e, E: sqlx::SqliteExecutor<'e>>(
    pool: E,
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

/// Saves a scale's settings as one transaction (ninth review P1-01): the
/// stored load cell is read inside it, and when the cell changes the new
/// physical unit, the settings and the `replaced` history entry are written
/// together, or none of them. Two saves at once are serialised by the write
/// lock, so a change of cell makes one new unit. Returns whether the cell
/// changed.
///
/// # Errors
/// Storage failures; nothing is written then.
pub async fn save_settings(
    db: &rhizo_storage::HubDb,
    node: &str,
    component: &str,
    s: &Settings,
    module: &str,
    now: i64,
) -> sqlx::Result<bool> {
    let mut tx = db.pool().begin_write().await?;
    let before: Option<Option<String>> = sqlx::query_scalar(
        "SELECT load_cell FROM scale_settings WHERE node_id=? AND component_id=?",
    )
    .bind(node)
    .bind(component)
    .fetch_optional(&mut *tx)
    .await?;
    let before = before.flatten();
    // Another load cell is another scale: its calibration starts again.
    let swapped = before.is_some() && before != s.load_cell;
    if swapped {
        new_unit(
            &mut *tx,
            node,
            component,
            Some(module),
            now,
            Some("load cell changed"),
        )
        .await?;
    }
    sqlx::query("INSERT INTO scale_settings(node_id,component_id,role,plant_id,container_g,capacity_g,density,low_water_g,stability_g,load_cell,rated_g,platform_g,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(node_id,component_id) DO UPDATE SET role=excluded.role,plant_id=excluded.plant_id,container_g=excluded.container_g,capacity_g=excluded.capacity_g,density=excluded.density,low_water_g=excluded.low_water_g,stability_g=excluded.stability_g,load_cell=excluded.load_cell,rated_g=excluded.rated_g,platform_g=excluded.platform_g,updated_at=excluded.updated_at")
        .bind(node).bind(component).bind(&s.role).bind(&s.plant_id).bind(s.container_g).bind(s.capacity_g).bind(s.density).bind(s.low_water_g).bind(s.stability_g).bind(&s.load_cell).bind(s.rated_g).bind(s.platform_g).bind(now)
        .execute(&mut *tx)
        .await?;
    if swapped {
        crate::hardware::store::record_on(
            &mut tx,
            node,
            now,
            "replaced",
            None,
            None,
            None,
            Some(component),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(swapped)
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

/// The physical unit a scale operation starts on, and when it went in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitNow {
    /// The unit number (1 until the first replacement).
    pub unit: i64,
    /// When the unit was fitted, if it replaced another.
    pub replaced_at: Option<i64>,
}

/// The current physical unit of a scale (fourth review P2): read once when
/// an operation starts, so its samples come from this unit only and its
/// write can check the unit is still the one fitted.
///
/// # Errors
/// Storage failures.
pub async fn unit_now(pool: &SqlitePool, node: &str, component: &str) -> sqlx::Result<UnitNow> {
    let row: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT unit, replaced_at FROM component_units WHERE node_id=? AND component_id=?",
    )
    .bind(node)
    .bind(component)
    .fetch_optional(pool)
    .await?;
    Ok(row.map_or(
        UnitNow {
            unit: 1,
            replaced_at: None,
        },
        |(unit, replaced_at)| UnitNow { unit, replaced_at },
    ))
}

/// Why a calibration was not accepted.
#[derive(Debug)]
pub enum AcceptError {
    /// No complete draft series for the current physical unit (none, already
    /// accepted, or taken on a unit since replaced).
    NoSeries,
    /// The draft is not the one previewed: another series replaced it, or
    /// its zero or reference changed since.
    Stale,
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

/// The draft calibration a request read when it started: its id and stored
/// series, which a later write must still find.
#[derive(Clone, Debug)]
pub struct DraftSeen {
    /// The draft's id.
    pub id: String,
    /// Its `samples_json` as read.
    pub samples_json: String,
}

/// Writes one step (`zero` or `reference`) of a scale's draft calibration,
/// only over the draft the request saw (review P2). With a draft seen, the
/// write happens only if that draft is still a draft with the same series;
/// without one, a new draft is created, and the unique index
/// `idx_one_scale_draft` refuses a second draft that a concurrent request
/// created meanwhile. `Ok(false)` reports the lost race: nothing was written.
/// A new zero drops a reference taken against the old one. Every write is
/// also conditional on `unit` still being the fitted unit: a scale replaced
/// meanwhile makes it a lost race (fourth review P2).
///
/// # Errors
/// Storage failures other than the refused second draft.
#[allow(clippy::too_many_arguments)] // one per column of the draft
pub async fn write_draft(
    pool: &SqlitePool,
    (node, component, unit): (&str, &str, i64),
    seen: Option<&DraftSeen>,
    key: &str,
    value: Value,
    (module, simulated): (&str, bool),
    now: i64,
) -> sqlx::Result<bool> {
    if let Some(seen) = seen {
        let mut samples: Value = serde_json::from_str(&seen.samples_json).unwrap_or_default();
        samples[key] = value;
        if key == "zero" {
            samples.as_object_mut().map(|o| o.remove("reference"));
        }
        let done = sqlx::query(
            "UPDATE component_calibrations SET samples_json=?1, updated_at=?2 WHERE calibration_id=?3 AND state='draft' AND samples_json=?4
               AND unit=?5 AND coalesce((SELECT unit FROM component_units WHERE node_id=?6 AND component_id=?7),1)=?5",
        )
        .bind(samples.to_string())
        .bind(now)
        .bind(&seen.id)
        .bind(&seen.samples_json)
        .bind(unit)
        .bind(node)
        .bind(component)
        .execute(pool)
        .await?;
        return Ok(done.rows_affected() == 1);
    }
    let made = sqlx::query("INSERT INTO component_calibrations(calibration_id,node_id,component_id,kind,model,unit,source,state,samples_json,created_at,updated_at)
         SELECT ?1,?2,?3,'scale_factor',?4,?5,?6,'draft',?7,?8,?8
         WHERE coalesce((SELECT unit FROM component_units WHERE node_id=?2 AND component_id=?3),1)=?5")
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(node)
        .bind(component)
        .bind(module)
        .bind(unit)
        .bind(if simulated { "simulated" } else { "real" })
        .bind(json!({ key: value }).to_string())
        .bind(now)
        .execute(pool)
        .await;
    match made {
        Ok(done) => Ok(done.rows_affected() == 1),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Ok(false),
        Err(e) => Err(e),
    }
}

/// The revision of a draft series: a digest of its stored samples, so any
/// change to the zero or the reference is a new revision, also within one
/// millisecond.
#[must_use]
pub fn draft_revision(samples_json: &str) -> String {
    // FNV-1a, 64 bits: a change detector, not a security measure.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in samples_json.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Accepts the draft calibration of a scale's current physical unit, all or
/// nothing (MOD-03), and only the draft and series that were previewed
/// (`previewed`: its id and [`draft_revision`]): the factor, clearing the tare taken with the previous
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
    previewed: (&str, &str),
    now: i64,
) -> Result<Calibration, AcceptError> {
    let mut tx = db.pool().begin_write().await?;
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
    // Only the draft the person saw, with the series they saw (review P1).
    if previewed != (id.as_str(), draft_revision(&samples).as_str()) {
        return Err(AcceptError::Stale);
    }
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
