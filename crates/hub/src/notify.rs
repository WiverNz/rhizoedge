//! ADR-034. Observer only. No command transport or MQTT publisher.
use chrono::Timelike as _;
use rhizo_storage::BeginWrite as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Row as _, SqliteConnection, SqlitePool};
use std::time::Duration;
use uuid::Uuid;

mod api;
mod cameras;
mod delivery;
mod evidence;
pub mod homeassistant;
#[cfg(test)]
mod isolation;
mod nodes;
mod plants;
mod power;
mod routes;
mod scales;
mod secrets;
mod smtp;
mod webhook;
pub(crate) use api::routes;
pub use delivery::run as deliver;
type Result<T> = std::result::Result<T, sqlx::Error>;

#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    rules: Vec<routes::Route>,
    escalate_s: u32,
    telegram: bool,
    recipients: Vec<String>,
    critical_only: bool,
    categories: Vec<String>,
    objects: Vec<String>,
    delay_s: Option<u32>,
    cooldown_s: Option<u32>,
    repeat_s: u32,
    quiet_start: u8,
    quiet_end: u8,
    zone: String,
    no_recovery: bool,
    language: String,
    hub_url: String,
    retention_days: Option<u32>,
    email: smtp::Config,
    webhook: webhook::Config,
    home_assistant: homeassistant::Config,
    /// Optimistic concurrency token for every settings write, including non-secret edits.
    revision: u64,
    /// The revision of the channel secrets these settings go with (ninth
    /// review P1-02): set by the Hub, never by a client. A worker reads the
    /// secrets of exactly this revision, so an address and a secret always
    /// come from the same save.
    secrets_revision: u64,
}

impl Settings {
    fn quiet(&self, now: i64) -> bool {
        let Some(dt) = chrono::DateTime::from_timestamp_millis(now) else {
            return false;
        };
        let Ok(zone) = self.zone.parse::<chrono_tz::Tz>() else {
            return false;
        };
        let h = dt.with_timezone(&zone).hour() as u8;
        if self.quiet_start <= self.quiet_end {
            h >= self.quiet_start && h < self.quiet_end
        } else {
            h >= self.quiet_start || h < self.quiet_end
        }
    }
    async fn load(pool: &SqlitePool) -> Result<Self> {
        Self::read(pool).await
    }

    async fn read<'e>(db: impl sqlx::SqliteExecutor<'e>) -> Result<Self> {
        let raw: String = sqlx::query_scalar("SELECT settings FROM notification_settings")
            .fetch_one(db)
            .await?;
        serde_json::from_str(&raw).map_err(|e| sqlx::Error::Decode(Box::new(e)))
    }
}

/// Declares every alert rule once (MOD-16): its variant and its durable id,
/// the `kind` stored in `alert_episodes` and sent to the journal and the UI.
/// The enum, [`Rule::id`], [`RULES`] and the serialisation all come from here,
/// so a new rule is one line. Never change an id: stored episodes carry it.
macro_rules! rules {
    ($($(#[$doc:meta])* $variant:ident => $id:literal, [$en:literal, $de:literal, $ru:literal, $es:literal],)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Rule {
            $($(#[$doc])* $variant,)*
        }
        impl Rule {
            /// The durable id.
            const fn id(self) -> &'static str {
                match self {
                    $(Self::$variant => $id,)*
                }
            }
            /// Its words in outgoing messages: English, German, Russian,
            /// Spanish, declared with the rule (MOD-16).
            const fn words(self) -> [&'static str; 4] {
                match self {
                    $(Self::$variant => [$en, $de, $ru, $es],)*
                }
            }
        }
        /// Every rule, in the order the journal catalog lists them.
        const RULES: &[Rule] = &[$(Rule::$variant,)*];
    };
}

/// The words of a rule's id, from its declaration.
pub(crate) fn rule_words(id: &str) -> Option<[&'static str; 4]> {
    RULES.iter().find(|r| r.id() == id).map(|r| r.words())
}

rules! {
    Offline => "node.offline", ["Node unreachable", "Node nicht erreichbar", "Node недоступен", "Node sin conexión"],
    Leak => "safety.leak", ["Leak", "Leck", "Протечка", "Fuga"],
    Lockout => "safety.lockout", ["Lockout", "Sperre", "Блокировка", "Bloqueo"],
    Empty => "tank.empty", ["Tank empty", "Tank leer", "Резервуар пуст", "Depósito vacío"],
    Fault => "component.fault", ["Sensor fault", "Sensorfehler", "Ошибка датчика", "Fallo del sensor"],
    Threshold => "plant.threshold", ["Plant limits", "Pflanzengrenzen", "Пороги растения", "Límites de planta"],
    Broker => "hub.broker", ["MQTT offline", "MQTT getrennt", "Нет связи с MQTT", "MQTT desconectado"],
    Sync => "cloud.sync", ["Cloud sync", "Cloud-Sync", "Синхронизация Cloud", "Sincronización Cloud"],
    Camera => "camera.unavailable", ["Camera offline", "Kamera offline", "Камера недоступна", "Cámara sin conexión"],
    Drift => "config.drift", ["Configuration mismatch", "Konfiguration weicht ab", "Конфигурация отличается", "Configuración distinta"],
    Pump => "pump.fault", ["Pump fault", "Pumpenfehler", "Ошибка насоса", "Fallo de bomba"],
    Watering => "watering.failure", ["Watering failed or interrupted", "Bewässerung fehlgeschlagen oder unterbrochen", "Полив не удался или прерван", "Riego fallido o interrumpido"],
    Watchdog => "node.watchdog", ["Watchdog reset", "Watchdog-Neustart", "Перезапуск по watchdog", "Reinicio por watchdog"],
    Update => "ota.failure", ["Update failed or rolled back", "Update fehlgeschlagen oder zurückgesetzt", "Ошибка или откат обновления", "Actualización fallida o revertida"],
    Config => "config.failure", ["Configuration rejected", "Konfiguration abgelehnt", "Конфигурация отклонена", "Configuración rechazada"],
    Clock => "node.clock", ["Clock out of sync", "Uhr nicht synchron", "Время не синхронизировано", "Reloj sin sincronizar"],
    Telemetry => "node.telemetry", ["Telemetry overdue", "Messdaten überfällig", "Нет свежей телеметрии", "Telemetría atrasada"],
    Modbus => "component.modbus", ["Modbus fault", "Modbus-Fehler", "Ошибка Modbus", "Fallo de Modbus"],
    Crc => "component.crc", ["Repeated CRC errors", "Wiederholte CRC-Fehler", "Повторные ошибки CRC", "Errores CRC repetidos"],
    Timeout => "component.timeout", ["Repeated timeouts", "Wiederholte Zeitüberschreitungen", "Повторные тайм-ауты", "Tiempos de espera agotados"],
    I2c => "component.i2c", ["I2C fault", "I2C-Fehler", "Ошибка I2C", "Fallo de I2C"],
    Calibration => "component.calibration", ["Calibration required", "Kalibrierung erforderlich", "Нужна калибровка", "Se necesita calibración"],
    Power => "power.fault", ["Power sensor fault", "Fehler der Leistungsmessung", "Ошибка датчика питания", "Fallo del sensor de energía"],
    Voltage => "power.voltage", ["Voltage outside limits", "Spannung außerhalb der Grenzen", "Напряжение вне диапазона", "Tensión fuera de rango"],
    Current => "power.current", ["Current outside limits", "Strom außerhalb der Grenzen", "Ток вне диапазона", "Corriente fuera de rango"],
    Timer => "pump.timer", ["Pump timer tripped", "Pumpentimer ausgelöst", "Сработал таймер насоса", "Temporizador de bomba activado"],
    Supply => "pump.supply_cut", ["Pump supply cut", "Pumpenstrom abgeschaltet", "Питание насоса отключено", "Alimentación de bomba cortada"],
    Unprocessed => "observer.unprocessed", ["Record could not be processed", "Eintrag nicht verarbeitet", "Запись не обработана", "Registro sin procesar"],
    ScaleUnavailable => "scale.unavailable", ["Scale not answering", "Waage antwortet nicht", "Весы не отвечают", "La balanza no responde"],
    ScaleOverload => "scale.overload", ["Scale overloaded", "Waage überlastet", "Весы перегружены", "Balanza sobrecargada"],
    ScaleUnstable => "scale.unstable", ["Scale reading unstable", "Waagenwert instabil", "Показания весов нестабильны", "Lectura de balanza inestable"],
    ReservoirLow => "reservoir.low", ["Reservoir almost empty", "Vorratsbehälter fast leer", "Резервуар почти пуст", "Depósito casi vacío"],
    ReservoirLoss => "reservoir.unusual_loss", ["Unusual loss of reservoir water", "Ungewöhnlicher Wasserverlust im Behälter", "Необычная потеря воды в резервуаре", "Pérdida inusual de agua del depósito"],
    NotDelivered => "watering.not_delivered", ["Expected water not detected", "Erwartetes Wasser nicht festgestellt", "Ожидаемая подача воды не обнаружена", "No se detectó el agua esperada"],
    DoseMismatch => "dose.mismatch", ["Measured dose differs from the estimate", "Gemessene Menge weicht von der Schätzung ab", "Измеренная доза отличается от расчётной", "La dosis medida difiere de la estimada"],
    /// A measuring module changed something on its own (a KIT0176 button):
    /// the Hub's calibration stays in use but needs a check with a known mass.
    ScaleCheck => "scale.check_calibration", ["Scale module changed by its buttons: check the calibration", "Waagenmodul über seine Tasten geändert: Kalibrierung prüfen", "Модуль весов изменён кнопками: проверьте калибровку", "Módulo de balanza cambiado con sus botones: compruebe la calibración"],
    /// The estimated remaining energy of a stored-energy source is below the
    /// owner's level (PRD 210). An estimate, labelled so; never a watering input.
    EnergyLow => "power.energy_low", ["Estimated energy of the power source is low", "Geschätzte Energie der Stromquelle ist niedrig", "Расчётный запас энергии источника питания низкий", "La energía estimada de la fuente de alimentación es baja"],
    /// Several wakes in a row delivered nothing (Wi-Fi, broker or Hub).
    WakeFailures => "node.wake_failures", ["Node woke several times without reaching the Hub", "Node ist mehrmals aufgewacht, ohne den Hub zu erreichen", "Node несколько раз просыпался и не смог связаться с Hub", "El Node despertó varias veces sin llegar al Hub"],
    /// Measured energy of the last 24 hours above the owner's budget.
    Budget => "power.budget", ["Energy use above the daily budget", "Energieverbrauch über dem Tagesbudget", "Потребление энергии выше суточного бюджета", "Consumo de energía por encima del presupuesto diario"],
    /// Supply voltage outside the owner's range on the source's monitor.
    SupplyRange => "power.supply_range", ["Supply voltage outside the set range", "Versorgungsspannung außerhalb des Bereichs", "Напряжение питания вне заданного диапазона", "Tensión de alimentación fuera del rango"],
    /// A fuel gauge watches the battery with the wrong parameters: sealed
    /// with an unknown key, another chemistry variant, or an update given up
    /// (ADR-036). Its readings may be off; nothing else depends on them.
    Gauge => "power.gauge", ["Battery gauge not set up for this battery", "Akkumesser nicht für diesen Akku eingerichtet", "Измеритель заряда не настроен под этот аккумулятор", "Medidor de batería no configurado para esta batería"],
}

impl Serialize for Rule {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(self.id())
    }
}

#[derive(Default, Serialize)]
struct Object {
    node: Option<String>,
    plant: Option<String>,
    component: Option<String>,
    metric: Option<String>,
    simulated: bool,
}
impl Object {
    fn from(r: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            node: r.get("node_id"),
            plant: r.get("plant_id"),
            component: r.get("component_id"),
            metric: r.get("metric"),
            simulated: r.get("simulated"),
        }
    }
}

async fn transition(c: &mut SqliteConnection, id: &str, stage: &str, now: i64) -> Result<()> {
    sqlx::query("INSERT INTO observer_events SELECT ?,kind||'.'||?,severity,?,?,?,node_id,plant_id,component_id,id,json_object('first_at',first_at,'count',occurrences,'metric',metric),simulated FROM alert_episodes WHERE id=?")
 .bind(Uuid::now_v7().to_string()).bind(stage).bind(now).bind(now).bind(if stage=="acknowledged"{"user"}else{"hub"}).bind(id).execute(c).await?;
    Ok(())
}

async fn notify(
    c: &mut SqliteConnection,
    s: &Settings,
    id: &str,
    stage: &str,
    now: i64,
) -> Result<()> {
    transition(c, id, stage, now).await?;
    let r = sqlx::query("SELECT * FROM alert_episodes WHERE id=?")
        .bind(id)
        .fetch_one(&mut *c)
        .await?;
    let obj = Object::from(&r);
    let kind: &str = r.get("kind");
    let severity: &str = r.get("severity");
    let objects: Vec<_> = [obj.node, obj.plant, obj.component, obj.metric]
        .into_iter()
        .flatten()
        .collect();
    let label = objects.join(" / ");
    let recipients = if obj.simulated {
        vec![]
    } else {
        routes::recipients(s, kind, severity, &objects, stage)
    };
    if stage == "resolved" {
        sqlx::query(
            "UPDATE notifications SET status='obsolete' WHERE episode=? AND status='pending'",
        )
        .bind(id)
        .execute(&mut *c)
        .await?;
    }
    for (channel, recipient) in std::iter::once(("ui", String::new())).chain(recipients) {
        let local = channel == "ui";
        if !local && stage=="resolved" && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM notifications WHERE episode=? AND channel=? AND recipient=? AND status='sent')").bind(id).bind(channel).bind(&recipient).fetch_one(&mut *c).await? {continue}
        let cooldown = i64::from(s.cooldown_s.unwrap_or(300)) * 1000;
        let suppressed=!local && severity!="critical" && stage!="resolved" && stage!="escalated" && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM notifications WHERE channel=? AND recipient=? AND kind=? AND object=? AND status='sent' AND stage!='resolved' AND EXISTS(SELECT 1 FROM notification_log WHERE delivery=notifications.id AND outcome='sent' AND at>?))").bind(channel).bind(&recipient).bind(kind).bind(&label).bind(now-cooldown).fetch_one(&mut *c).await?;
        let full = !local
            && sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM notifications WHERE channel=? AND status='pending'",
            )
            .bind(channel)
            .fetch_one(&mut *c)
            .await?
                >= 1000;
        sqlx::query("INSERT INTO notifications(episode,kind,object,stage,severity,created,channel,recipient,status,due) VALUES(?,?,?,?,?,?,?,?,?,?)")
 .bind(id).bind(kind).bind(if obj.simulated{format!("[SIM] {label}")}else{label.clone()}).bind(stage).bind(severity).bind(now).bind(channel).bind(&recipient).bind(if local{"sent"}else if full{"overflow"}else if suppressed{"suppressed"}else{"pending"}).bind(now).execute(&mut *c).await?;
    }
    Ok(())
}

async fn observe(
    pool: &SqlitePool,
    s: &Settings,
    rule: Rule,
    obj: Object,
    bad: bool,
    critical: bool,
    now: i64,
) -> Result<()> {
    let key = json!([rule, obj]).to_string();
    let row = sqlx::query(
        "SELECT id,opened,severity FROM alert_episodes WHERE problem=? AND resolved IS NULL",
    )
    .bind(&key)
    .fetch_optional(pool)
    .await?;
    let escalation = row
        .as_ref()
        .is_some_and(|r| critical && r.get::<&str, _>("severity") != "critical");
    if bad == row.is_some() && !escalation {
        if bad && matches!(rule, Rule::Leak | Rule::Fault | Rule::Empty) {
            sqlx::query("UPDATE alert_episodes SET last_at=?,occurrences=occurrences+1 WHERE problem=? AND resolved IS NULL AND last_at<?").bind(now).bind(key).bind(now).execute(pool).await?;
        }
        return Ok(());
    }
    let mut tx = pool.begin_write().await?;
    if let Some(r) = row {
        let id: &str = r.get("id");
        if bad {
            sqlx::query(
                "UPDATE alert_episodes SET severity='critical',due=?,acknowledged=NULL WHERE id=?",
            )
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            if r.get::<Option<i64>, _>("opened").is_some() {
                notify(&mut tx, s, id, "escalated", now).await?
            }
        } else {
            sqlx::query("UPDATE alert_episodes SET resolved=? WHERE id=?")
                .bind(now)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            if r.get::<Option<i64>, _>("opened").is_some() {
                notify(&mut tx, s, id, "resolved", now).await?
            } else {
                transition(&mut tx, id, "cleared", now).await?
            }
        }
    } else {
        let id = Uuid::now_v7().to_string();
        let due = if critical {
            now
        } else {
            now + i64::from(s.delay_s.unwrap_or(60)) * 1000
        };
        sqlx::query("INSERT INTO alert_episodes(id,problem,kind,severity,node_id,plant_id,component_id,metric,simulated,first_at,last_at,due,opened) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)")
 .bind(&id).bind(key).bind(rule.id()).bind(if critical{"critical"}else{"warning"}).bind(obj.node).bind(obj.plant).bind(obj.component).bind(obj.metric).bind(obj.simulated).bind(now).bind(now).bind(due).bind((due==now).then_some(now)).execute(&mut *tx).await?;
        if due == now {
            notify(&mut tx, s, &id, "active", now).await?
        } else {
            transition(&mut tx, &id, "detected", now).await?
        }
    }
    tx.commit().await
}

async fn samples(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    let rows=sqlx::query("SELECT m.id,m.received_at,m.node_id,m.sensor_id,m.point,m.kind,m.quality,m.value_bool,m.value_num,m.unit,n.simulated,d.telemetry_interval_seconds FROM measurements m JOIN observer_nodes n USING(node_id) JOIN nodes d USING(node_id) WHERE m.id>(SELECT cursor FROM notification_settings) AND m.origin='live' ORDER BY m.id LIMIT 256").fetch_all(pool).await?;
    let mut cursor: i64 = 0;
    for r in rows {
        cursor = r.get("id");
        let at: i64 = r.get("received_at");
        let age = crate::node::health::max_sample_age_seconds(r.get("telemetry_interval_seconds"));
        if at > now || (now - at >= age * 1000 && r.get::<&str, _>("kind") != "leak_state") {
            continue;
        }
        let kind: &str = r.get("kind");
        let obj = Object {
            node: r.get("node_id"),
            component: r.get("sensor_id"),
            simulated: r.get("simulated"),
            ..Object::default()
        };
        let stream = json!([obj, kind, r.get::<&str, _>("point")]).to_string();
        let prior: Option<i64> =
            sqlx::query_scalar("SELECT at FROM observer_streams WHERE stream=?")
                .bind(&stream)
                .fetch_optional(pool)
                .await?;
        if prior.is_some_and(|p| at <= p) {
            continue;
        }
        let quality: &str = r.get("quality");
        // A raw reply proves the sensor answers. It does not establish
        // a calibrated value or clear the specific leak or tank condition.
        let answered = matches!(quality, "ok" | "uncalibrated")
            && (r
                .get::<Option<f64>, _>("value_num")
                .is_some_and(f64::is_finite)
                || r.get::<Option<bool>, _>("value_bool").is_some());
        if (answered && now - at < age * 1000) || quality == "fault" {
            let fault = Object {
                component: obj.component.clone(),
                metric: Some(kind.to_owned()),
                node: obj.node.clone(),
                simulated: obj.simulated,
                ..Object::default()
            };
            observe(
                pool,
                s,
                Rule::Fault,
                fault,
                quality == "fault",
                matches!(kind, "leak_state" | "tank_level"),
                now,
            )
            .await?;
        }
        if matches!(kind, "load_voltage" | "load_current" | "load_power")
            && (quality == "fault" || answered)
        {
            observe(
                pool,
                s,
                Rule::Power,
                Object {
                    node: obj.node.clone(),
                    component: obj.component.clone(),
                    metric: Some(kind.into()),
                    simulated: obj.simulated,
                    ..Object::default()
                },
                quality == "fault",
                false,
                now,
            )
            .await?;
        }
        if quality == "ok" {
            match kind {
                "leak_state" => {
                    if let Some(value) = r.get::<Option<bool>, _>("value_bool")
                        && (value || now - at < age * 1000)
                    {
                        observe(pool, s, Rule::Leak, obj, value, true, now).await?
                    }
                }
                "tank_level" if r.get::<&str, _>("unit") == "percent" => {
                    if let Some(v) = r
                        .get::<Option<f64>, _>("value_num")
                        .filter(|v| (0.0..=100.0).contains(v))
                    {
                        observe(pool, s, Rule::Empty, obj, v == 0.0, true, now).await?
                    }
                }
                _ => (),
            }
        }
        sqlx::query("INSERT OR REPLACE INTO observer_streams VALUES(?,?,?)")
            .bind(stream)
            .bind(at)
            .bind(cursor)
            .execute(pool)
            .await?;
    }
    if cursor > 0 {
        sqlx::query("UPDATE notification_settings SET cursor=?")
            .bind(cursor)
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub(crate) async fn pass(pool: &SqlitePool, now: i64, connected: bool) -> Result<()> {
    let s = Settings::load(pool).await?;
    evidence::changes(pool, &s, now).await?;
    samples(pool, &s, now).await?;
    evidence::diagnostics(pool, &s, now).await?;
    scales::pass(pool, &s, now).await?;
    power::pass(pool, &s, now).await?;
    observe(
        pool,
        &s,
        Rule::Broker,
        Object::default(),
        !connected,
        false,
        now,
    )
    .await?;
    nodes::pass(pool, &s, now).await?;
    plants::pass(pool, &s, now).await?;
    cameras::pass(pool, &s, now).await?;
    let failing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pending_cloud_events WHERE status='pending' AND attempts>0)",
    )
    .fetch_one(pool)
    .await?;
    observe(pool, &s, Rule::Sync, Object::default(), failing, false, now).await?;
    // A record the Hub could not process stays a problem until it is retried
    // or dismissed. It never counts as the normal state of the equipment.
    let rows = sqlx::query("SELECT source||':'||kind AS what,max(safety) AS safety,max(parked) AS parked FROM (SELECT source,kind,safety,state='parked' AS parked FROM observer_rejects) GROUP BY source,kind").fetch_all(pool).await?;
    for r in rows {
        observe(
            pool,
            &s,
            Rule::Unprocessed,
            Object {
                component: r.get("what"),
                ..Object::default()
            },
            r.get::<bool, _>("parked"),
            r.get::<bool, _>("safety"),
            now,
        )
        .await?;
    }
    routes::escalate(pool, &s, now).await?;
    let repeat = i64::from(s.repeat_s) * 1000;
    let rows = sqlx::query("SELECT id,opened FROM alert_episodes WHERE resolved IS NULL AND acknowledged IS NULL AND ((opened IS NULL AND due<=?) OR (? > 0 AND reminders<3 AND coalesce(reminded,opened)<=?))").bind(now).bind(repeat).bind(now-repeat).fetch_all(pool).await?;
    for r in rows {
        let id: &str = r.get("id");
        let reminder = r.get::<Option<i64>, _>("opened").is_some();
        let mut tx = pool.begin_write().await?;
        if sqlx::query("UPDATE alert_episodes SET opened=coalesce(opened,?),reminded=?,reminders=reminders+? WHERE id=? AND acknowledged IS NULL").bind(now).bind(now).bind(reminder).bind(id).execute(&mut *tx).await?.rows_affected()>0{
 notify(&mut tx,&s,id,if reminder{"reminder"}else{"active"},now).await?;
 }
        tx.commit().await?;
    }
    evidence::export(pool).await
}

async fn prune(pool: &SqlitePool, now: i64) -> Result<()> {
    let cutoff =
        now - i64::from(Settings::load(pool).await?.retention_days.unwrap_or(90)) * 86400000;
    for sql in [
        "DELETE FROM observer_escalations WHERE at<? AND episode NOT IN (SELECT id FROM alert_episodes WHERE resolved IS NULL)",
        "DELETE FROM observer_rejects WHERE state!='parked' AND handled_at<?",
        "DELETE FROM notification_log WHERE delivery IN (SELECT id FROM notifications WHERE status!='pending' AND created<? LIMIT 250)",
        "DELETE FROM notifications WHERE id IN (SELECT id FROM notifications WHERE status!='pending' AND created<? LIMIT 250)",
        "DELETE FROM observer_events WHERE id IN (SELECT id FROM observer_events WHERE received_at<? AND id NOT IN (SELECT event_id FROM observer_exports) AND severity!='critical' AND (kind IN ('hub.started','notification.failed') OR correlation_id IN (SELECT id FROM alert_episodes WHERE resolved IS NOT NULL)) LIMIT 250)",
        "DELETE FROM alert_episodes WHERE id IN (SELECT id FROM alert_episodes WHERE resolved<? AND severity!='critical' AND NOT EXISTS(SELECT 1 FROM observer_events WHERE correlation_id=alert_episodes.id) LIMIT 250)",
    ] {
        sqlx::query(sql).bind(cutoff).execute(pool).await?;
    }
    Ok(())
}

/// Run independently of ingestion, control and external delivery.
pub async fn run(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    metrics: crate::metrics::Metrics,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> std::result::Result<(), String> {
    let mut ticks = 0;
    let pool = db.pool();
    // addobjects upgrades DDL only. Seed old databases without replaying years of telemetry.
    let mut initialized = false;
    let mut timer = tokio::time::interval(Duration::from_secs(2));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
        _=stop.changed()=>return Ok(()),
        _=timer.tick()=>{
        let now=clock.now().timestamp_millis();
        if !initialized {
        if sqlx::query("INSERT OR IGNORE INTO notification_settings(id,settings,cursor) SELECT 1,'{}',max(coalesce(max(id),0)-256,0) FROM measurements").execute(pool).await.is_err(){tracing::warn!("observer startup failed");continue}
        initialized=true;
        let _=record(pool,Fact::Started,now).await;
        }
        if pass(pool,now,metrics.connection.get()==3).await.is_err(){tracing::warn!("event observer unavailable");}
        ticks+=1;
        if ticks>=300{ticks=0;if prune(pool,now).await.is_err(){tracing::warn!("journal retention unavailable");}}
        }
        }
    }
}

/// Keep a record the Hub could not process, with why and when, instead of
/// dropping it or blocking what follows. `record` is the original row or body,
/// cut to 4 KiB; `truncated` rows cannot be retried.
pub(crate) async fn park(
    c: &mut SqliteConnection,
    source: &str,
    reference: &str,
    kind: &str,
    reason: &str,
    record: &str,
    now: i64,
) -> Result<()> {
    let truncated = record.len() > 4096;
    let mut cut = record.len().min(4096);
    while !record.is_char_boundary(cut) {
        cut -= 1;
    }
    // Whether the code names a safety subject: such a record is critical, so
    // the warning delay cannot hide it.
    let safety = [
        "safety", "pump", "leak", "lockout", "stop", "watchdog", "supply",
    ]
    .iter()
    .any(|w| kind.contains(w));
    sqlx::query("INSERT INTO observer_rejects(source,reference,kind,reason,detected_at,record,truncated,safety) VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(source,reference) DO UPDATE SET reason=excluded.reason,detected_at=excluded.detected_at,state='parked',handled_at=NULL")
        .bind(source).bind(reference).bind(kind.chars().take(96).collect::<String>()).bind(reason).bind(now).bind(&record[..cut]).bind(truncated).bind(safety)
        .execute(c).await?;
    Ok(())
}

/// Additional trusted facts without an existing durable domain record.
/// No API deserializer. In particular a browser cannot submit safety evidence.
pub enum Fact<'a> {
    /// This Hub process started.
    Started,
    /// A single firmware phase per operation, independent of byte progress.
    Firmware(&'a str, &'a str, &'a str),
    /// Final delivery failure. Journal only, never routed back to Telegram.
    DeliveryFailed(i64),
    /// A completed Bench Wiring comparison, keyed by its saved measurement ID.
    Bench(&'a Comparison<'a>),
    /// Something the Hub did about one Node's power (PRD 210): a profile
    /// applied, maintenance started or ended, an energy state changed.
    Power {
        /// Stable event type, for example `power.profile_changed`.
        kind: &'a str,
        /// The Node.
        node: &'a str,
        /// info or warning.
        severity: &'a str,
        /// Typed parameters.
        data: Value,
        /// Idempotency key.
        key: String,
    },
    /// Something the Hub did to or learnt about one Component (a scale
    /// calibrated, tared or checked; a reservoir refilled; a dose checked).
    /// `key` makes a repeat of the same fact idempotent.
    Component {
        /// Stable event type, for example `scale.tared`.
        kind: &'a str,
        /// The Node.
        node: &'a str,
        /// The Component.
        component: &'a str,
        /// info or warning.
        severity: &'a str,
        /// Correlation, for example the command of a checked dose.
        correlation: Option<&'a str>,
        /// Typed parameters; never raw readings or notes.
        data: Value,
        /// Idempotency key.
        key: String,
    },
}

/// A saved comparison from a revision-bound walkthrough. No raw frames or notes.
#[derive(Serialize)]
pub struct Comparison<'a> {
    /// Stable upstream measurement identifier.
    pub measurement: &'a str,
    /// Walkthrough slug.
    pub walkthrough: &'a str,
    /// Revision the measurement belongs to.
    pub revision: &'a str,
    /// Step number.
    pub step: u32,
    /// Observed instrument value.
    pub value: f64,
    /// Engineering unit.
    pub unit: &'a str,
    /// Lower criterion.
    pub min: f64,
    /// Upper criterion.
    pub max: f64,
    /// Verdict of the procedure.
    pub passed: bool,
}

/// Persist a trusted fact. Existing producers with a domain history use the view.
///
/// # Errors
/// Returns the storage error to the observer, never to an actuator.
///
/// Takes any executor, so a producer can record its fact in the transaction
/// of the change it describes; the insert is idempotent on the fact's key.
pub async fn record<'e, E>(pool: E, fact: Fact<'_>, at: i64) -> Result<()>
where
    E: sqlx::SqliteExecutor<'e>,
{
    let mut node = None;
    let mut correlation = None;
    let mut component: Option<&str> = None;
    let mut source = "hub";
    let mut severity = "info";
    let (id, kind, data) = match fact {
        Fact::Started => (
            Uuid::now_v7().to_string(),
            "hub.started".to_owned(),
            json!({}),
        ),
        Fact::DeliveryFailed(id) => {
            severity = "warning";
            (
                format!("delivery:{id}"),
                "notification.failed".into(),
                json!({"delivery":id}),
            )
        }
        Fact::Firmware(n, command, phase) => {
            source = "node";
            node = Some(n);
            correlation = Some(command);
            (
                format!("phase:{command}:{phase}"),
                format!("ota.{phase}"),
                json!({}),
            )
        }
        Fact::Component {
            kind,
            node: n,
            component: c,
            severity: sev,
            correlation: corr,
            data,
            key,
        } => {
            severity = sev;
            node = Some(n);
            correlation = corr;
            component = Some(c);
            (key, kind.to_owned(), data)
        }
        Fact::Power {
            kind,
            node: n,
            severity: sev,
            data,
            key,
        } => {
            severity = sev;
            node = Some(n);
            (key, kind.to_owned(), data)
        }
        Fact::Bench(m) => {
            source = "bench";
            correlation = Some(m.walkthrough);
            if !m.passed {
                severity = "warning"
            }
            (
                format!("bench:{}", m.measurement),
                "bench.compared".into(),
                json!(m),
            )
        }
    };
    sqlx::query("INSERT INTO observer_events SELECT ?,?,?,?,?,?, ?,NULL,?,?,?,coalesce((SELECT simulated FROM observer_nodes WHERE node_id=?),0) ON CONFLICT(id) DO NOTHING")
 .bind(id).bind(kind).bind(severity).bind(at).bind(at).bind(source).bind(node).bind(component).bind(correlation).bind(data.to_string()).bind(node).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    /// MOD-16: a rule is its declaration (id and outgoing words in `rules!`)
    /// and its evaluation in its subject's module; no provider or delivery
    /// code names a rule, so a new rule edits none of them.
    #[test]
    fn no_provider_names_a_rule() {
        let providers = [
            ("delivery.rs", include_str!("notify/delivery.rs")),
            ("smtp.rs", include_str!("notify/smtp.rs")),
            ("webhook.rs", include_str!("notify/webhook.rs")),
            ("routes.rs", include_str!("notify/routes.rs")),
        ];
        for (file, text) in providers {
            let code = text.split("\n#[cfg(test)]").next().unwrap_or("");
            for r in RULES {
                assert!(
                    !code.contains(&format!("\"{}\"", r.id())),
                    "{file} names the rule {}",
                    r.id()
                );
            }
        }
    }

    /// MOD-16: every rule has a unique durable id, its words in the four
    /// languages of outgoing messages, and its `notice_<id>` text in the four
    /// UI catalogs (their own files and all feature files). A new rule fails
    /// here until both exist, and nothing else has to list it.
    #[test]
    fn every_rule_has_an_id_and_words_everywhere() {
        let mut ids: Vec<&str> = RULES.iter().map(|r| r.id()).collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n, "a rule id is used twice");
        // Every UI catalog as the dashboard's build assembles it: each
        // language's file and every feature file (review P2: no feature named
        // here, so texts can move between files freely).
        let locales =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/rhizo-ui/src/locales");
        let mut features: Vec<std::path::PathBuf> = std::fs::read_dir(locales.join("features"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        // A feature directory's own messages too (MOD-15).
        let owned = locales.parent().unwrap().join("features");
        for e in std::fs::read_dir(owned).unwrap() {
            let file = e.unwrap().path().join("messages.json");
            if file.is_file() {
                features.push(file);
            }
        }
        features.sort();
        let read = |path: &std::path::Path| -> serde_json::Map<String, Value> {
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let catalogs: Vec<serde_json::Map<String, Value>> = ["en", "de", "ru", "es"]
            .iter()
            .map(|code| {
                let mut words = read(&locales.join(format!("{code}.json")));
                for file in &features {
                    for (key, texts) in read(file) {
                        words.insert(key, texts[*code].clone());
                    }
                }
                words
            })
            .collect();
        for rule in RULES {
            let id = rule.id();
            let words = delivery::label(id).unwrap_or_else(|| panic!("{id}: no message words"));
            assert!(words.iter().all(|w| !w.is_empty()), "{id}");
            for catalog in &catalogs {
                let key = format!("notice_{id}");
                assert!(
                    catalog
                        .get(&key)
                        .and_then(Value::as_str)
                        .is_some_and(|w| !w.is_empty()),
                    "{key}"
                );
            }
        }
        assert_eq!(json!(Rule::Offline), json!("node.offline"));
    }

    #[tokio::test]
    async fn history_and_token_boundary() {
        let a = TestApi::start().await;
        let pool = a.db.pool();
        record(pool, Fact::Started, 1).await.unwrap();
        for t in 1..=4 {
            record(pool, Fact::Firmware("sim", "upgrade", "downloading"), t)
                .await
                .unwrap();
        }
        record(pool, Fact::Firmware("sim", "upgrade", "verified"), 2)
            .await
            .unwrap();
        sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version) VALUES('sim',3,'applied',4,7)").execute(pool).await.unwrap();
        let data = a.get("/api/v1/journal?correlation_id=upgrade").await.1;
        assert_eq!(data["items"].as_array().unwrap().len(), 2);
        assert_eq!(
            a.get("/api/v1/journal?category=config").await.1["items"][0]["data"]["version"],
            7
        );
        assert_eq!(
            a.json(
                "POST",
                "/api/v1/notifications/settings",
                json!({"token":"invalid-test-marker","settings":{"telegram":true}})
            )
            .await
            .0,
            400
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_log WHERE body IS NOT NULL")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
        assert!(
            !a.get("/api/v1/notifications/settings")
                .await
                .1
                .to_string()
                .contains("invalid-test-marker")
        );
    }

    use super::*;
    use crate::api::testsupport::{TestApi, base};
    #[tokio::test]
    async fn offline_restart_ack_recovery() {
        let a = TestApi::start().await;
        a.with_node().await;
        let now = base().timestamp_millis();
        let pool = a.db.pool();
        sqlx::query("UPDATE nodes SET status='offline'")
            .execute(pool)
            .await
            .unwrap();
        pass(pool, now, true).await.unwrap();
        assert_eq!(a.get("/api/v1/alerts").await.1, json!([]));
        pass(pool, now + 60000, true).await.unwrap();
        pass(pool, now + 61000, true).await.unwrap();
        let b = TestApi::start_on(a.db.clone()).await;
        let alerts = b.get("/api/v1/alerts").await.1;
        assert_eq!(alerts.as_array().unwrap().len(), 1);
        let id = alerts[0]["id"].as_str().unwrap();
        assert_eq!(b.get("/api/v1/notifications").await.1["unread"], 1);
        assert_eq!(
            b.json("POST", &format!("/api/v1/alerts/{id}/ack"), json!({}))
                .await
                .1["changed"],
            1
        );
        b.node_connected().await;
        pass(pool, now + 62000, true).await.unwrap();
        assert_eq!(b.get("/api/v1/alerts").await.1[0]["state"], "resolved");
        let history = b
            .get(&format!(
                "/api/v1/journal?node_id=node-01&correlation_id={id}"
            ))
            .await
            .1;
        assert_eq!(history["items"].as_array().unwrap().len(), 4);
        assert_eq!(b.get("/api/v1/notifications").await.1["unread"], 2);
        b.json("POST", "/api/v1/notifications/read", json!({"all":true}))
            .await;
        assert_eq!(b.get("/api/v1/notifications").await.1["unread"], 0);
    }
    #[tokio::test]
    async fn leak_is_immediate_late_clear_ignored() {
        let a = TestApi::start().await;
        a.with_node().await;
        a.plant("fern").await;
        let pool = a.db.pool();
        sqlx::query("INSERT INTO plant_lockouts(plant_id,reason,kind,since) VALUES('fern','leak','latch',1)").execute(pool).await.unwrap();
        let now = base().timestamp_millis();
        a.sample_bool(base(), "tray", "tray", "leak_state", true)
            .await;
        pass(pool, now, true).await.unwrap();
        let alerts = a.get("/api/v1/alerts").await.1;
        assert_eq!(alerts.as_array().unwrap().len(), 2);
        for row in alerts.as_array().unwrap() {
            a.json(
                "POST",
                &format!("/api/v1/alerts/{}/ack", row["id"].as_str().unwrap()),
                json!({}),
            )
            .await;
        }
        a.sample_bool(
            base() - chrono::Duration::seconds(1),
            "tray",
            "tray",
            "leak_state",
            false,
        )
        .await;
        pass(pool, now + 10, true).await.unwrap();
        prune(pool, now + 100 * 86400000).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM plant_lockouts")
                .fetch_one(pool)
                .await
                .unwrap(),
            1
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM alert_episodes WHERE acknowledged IS NOT NULL AND resolved IS NULL").fetch_one(pool).await.unwrap(),2);
        a.sample_bool(
            base() + chrono::Duration::seconds(2),
            "tray",
            "tray",
            "leak_state",
            false,
        )
        .await;
        pass(pool, now + 2000, true).await.unwrap();
        assert_eq!(
            a.get("/api/v1/journal?component_id=tray").await.1["items"][0]["kind"],
            "safety.leak.resolved"
        );
    }

    #[tokio::test]
    async fn unknown_change_is_parked_visible_and_never_normal() {
        let a = TestApi::start().await;
        a.with_node().await;
        let pool = a.db.pool();
        let now = base().timestamp_millis();
        for (kind, value) in [("safety.overflow_v2", 1), ("pump.fault", 1)] {
            sqlx::query("INSERT INTO observer_changes(kind,node_id,component_id,at,value,simulated,reference) VALUES(?,'node-01','pump-0',?,?,0,'m1')")
                .bind(kind).bind(now).bind(value).execute(pool).await.unwrap();
        }
        pass(pool, now, true).await.unwrap();
        // The later known change was not held back by the unknown one.
        let alerts = a.get("/api/v1/alerts").await.1;
        let kinds: Vec<&str> = alerts
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"pump.fault"), "{alerts}");
        // The unknown safety record is a critical, immediate problem, not "normal".
        let unknown = alerts
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["kind"] == "observer.unprocessed")
            .unwrap();
        assert_eq!(unknown["severity"], "critical");
        assert_eq!(
            unknown["component_id"],
            "observer_changes:safety.overflow_v2"
        );
        let list = a.get("/api/v1/journal/unprocessed").await.1;
        let id = list[0]["id"].as_i64().unwrap();
        assert_eq!(list[0]["reason"], "unknown_kind");
        assert!(list[0]["record"].as_str().unwrap().contains("pump-0"));
        assert_eq!(
            a.json(
                "POST",
                &format!("/api/v1/journal/unprocessed/{id}/retry"),
                json!({})
            )
            .await
            .0,
            409
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM observer_changes")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
        pass(pool, now + 1000, true).await.unwrap();
        assert!(
            a.get("/api/v1/alerts")
                .await
                .1
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["kind"] == "observer.unprocessed" && v["state"] == "active")
        );
        assert_eq!(
            a.json(
                "POST",
                &format!("/api/v1/journal/unprocessed/{id}/dismiss"),
                json!({})
            )
            .await
            .1["changed"],
            1
        );
        pass(pool, now + 2000, true).await.unwrap();
        assert!(
            a.get("/api/v1/alerts")
                .await
                .1
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["kind"] == "observer.unprocessed" && v["state"] == "resolved")
        );
    }

    #[tokio::test]
    async fn bench_entries_parking_time_quality_and_cursor() {
        let a = TestApi::start().await;
        let pool = a.db.pool();
        let entry = |event: &str, at: &str, step: Option<u32>| json!({"installation":"library","event_id":event,"event":event,"walkthrough":"pump-check","revision":"r2","at":at,"step":step});
        let a = &a;
        let post = |body: Value| async move {
            a.json("POST", "/api/v1/hardware/bench-history", body).await
        };
        assert_eq!(
            post(entry("started", "2026-08-29T10:00:00Z", None)).await.1["changed"],
            1
        );
        assert_eq!(
            post(entry("step", "not a time", Some(2))).await.1["changed"],
            1
        );
        // A retry of the same entry records nothing new.
        assert_eq!(
            post(entry("step", "not a time", Some(2))).await.1["changed"],
            0
        );
        let step = a.get("/api/v1/journal?kind=bench.step").await.1;
        assert_eq!(step["items"][0]["data"]["time_source"], "received");
        assert_eq!(step["items"][0]["occurred_at"], base().timestamp_millis());
        // With Cloud sync on, an entry the Hub cannot accept is kept, not
        // refused or lost.
        sqlx::query("UPDATE cloud_sync_settings SET enabled=1 WHERE singleton=1")
            .execute(a.db.pool())
            .await
            .unwrap();
        let parked = post(entry("explode", "", None)).await;
        assert_eq!(
            (parked.0.as_u16(), parked.1["parked"].clone()),
            (200, json!(true))
        );
        let list = a.get("/api/v1/journal/unprocessed").await.1;
        assert_eq!(
            (
                list[0]["source"].as_str(),
                list[0]["kind"].as_str(),
                list[0]["safety"].as_bool()
            ),
            (Some("bench"), Some("bench.explode"), Some(false))
        );
        assert_eq!(
            a.json(
                "POST",
                &format!("/api/v1/journal/unprocessed/{}/retry", list[0]["id"]),
                json!({})
            )
            .await
            .0,
            409
        );
        // The problem it raises is shown here but stays on this computer, like
        // every bench record: nothing of it is queued for the Cloud.
        pass(a.db.pool(), a.clock.now().timestamp_millis(), true)
            .await
            .unwrap();
        let local: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM observer_events WHERE component_id LIKE 'bench:%'",
        )
        .fetch_one(a.db.pool())
        .await
        .unwrap();
        assert!(local > 0, "the unprocessed bench record is a problem here");
        let exported: i64 = sqlx::query_scalar("SELECT count(*) FROM observer_exports x JOIN observer_events e ON e.id=x.event_id WHERE e.source='bench' OR e.component_id LIKE 'bench:%' OR e.kind LIKE 'bench.%'")
            .fetch_one(a.db.pool())
            .await
            .unwrap();
        // The pass moves exports into the Cloud outbox at once: look there too.
        let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_cloud_events WHERE payload_json LIKE '%bench.%' OR payload_json LIKE '%bench:%'")
            .fetch_one(a.db.pool())
            .await
            .unwrap();
        assert_eq!((exported, queued), (0, 0));
        // A browser cannot submit bench facts.
        let refused = a
            .send(
                axum::http::Request::post("/api/v1/hardware/bench-history")
                    .header("origin", "http://127.0.0.1:18081")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        entry("started", "", None).to_string(),
                    ))
                    .unwrap(),
            )
            .await;
        assert!(refused.0.is_client_error(), "{}", refused.0);
        for cursor in [8, 8, 6] {
            let response = a
                .json(
                    "POST",
                    "/api/v1/hardware/bench-cursor",
                    json!({"installation":"test","cursor":cursor}),
                )
                .await;
            assert!(response.0.is_success(), "{response:?}");
        }
        let cursor = a.get("/api/v1/hardware/bench-history").await.1;
        assert_eq!(cursor["test"], 8);
        // Bench facts never open a problem or a notification.
        pass(pool, base().timestamp_millis(), true).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM notifications")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
    }

    #[test]
    fn one_job_per_destination_across_channels() {
        let mut s: Settings = serde_json::from_value(json!({
            "telegram": true, "recipients": ["42"],
            "email": {"enabled": true, "host": "smtp.example.test", "from": "hub@example.test", "to": ["a@example.test"]},
            "webhook": {"enabled": true, "url": "http://192.168.1.5:1880/rhizo"},
            "rules": [
                {"enabled": true, "priority": 1, "recipient": "42"},
                {"enabled": true, "priority": 2, "recipient": "42", "critical_only": true},
                {"enabled": true, "priority": 1, "channel": "email", "recipient": "a@example.test", "category": "safety"},
                {"enabled": true, "priority": 1, "channel": "webhook", "recipient": "webhook"}
            ]
        })).unwrap();
        assert!(routes::valid(&s) && s.email.valid() && s.webhook.valid());
        let leak = routes::recipients(&s, "safety.leak", "critical", &[], "active");
        assert_eq!(
            leak,
            [
                ("telegram", "42".to_owned()),
                ("email", "a@example.test".to_owned()),
                ("webhook", "webhook".to_owned())
            ]
        );
        let offline = routes::recipients(&s, "node.offline", "warning", &[], "active");
        assert_eq!(
            offline,
            [
                ("telegram", "42".to_owned()),
                ("webhook", "webhook".to_owned())
            ]
        );
        s.email.enabled = false;
        assert_eq!(
            routes::recipients(&s, "safety.leak", "critical", &[], "active").len(),
            2
        );
        // A rule may only name a configured destination of its channel.
        s.rules.push(
            serde_json::from_value(
                json!({"enabled":true,"channel":"email","recipient":"x@example.test"}),
            )
            .unwrap(),
        );
        assert!(!routes::valid(&s));
    }

    /// Ninth review P1-02: an address and its secret always come from the
    /// same save. Settings loaded before a change read the old secret (its
    /// file stays one revision), settings loaded after read the new one, and
    /// a save whose settings cannot be committed leaves the stored pair as
    /// it was. A client cannot set the revision.
    #[tokio::test]
    async fn settings_and_secrets_change_together() {
        let a = TestApi::start().await;
        let pool = a.db.pool();
        let _files = secrets::test_files(pool);
        let hook = |url: &str, revision: u64| json!({"settings": {"revision": revision, "webhook": {"enabled": true, "url": url, "scope": "local", "auth": "hmac"}, "secrets_revision": 99}, "webhook_secret": format!("webhook-secret-for-{}", url.len())});
        let save = |body: Value| a.json("POST", "/api/v1/notifications/settings", body);
        let r = save(hook("http://192.168.1.5:1880/a", 0)).await;
        assert_eq!(r.0, 200, "{}", r.1);
        let first = Settings::load(pool).await.unwrap();
        assert_eq!(first.secrets_revision, 1, "the Hub sets the revision");
        assert_eq!(save(hook("http://192.168.1.5:1880/bbbb", 1)).await.0, 200);
        let second = Settings::load(pool).await.unwrap();
        assert_eq!(second.secrets_revision, 2);
        assert_eq!(
            (
                first.webhook.url.as_str(),
                secrets::read(pool, delivery::WEBHOOK, first.secrets_revision)
                    .unwrap()
                    .as_deref()
            ),
            ("http://192.168.1.5:1880/a", Some("webhook-secret-for-25")),
            "a send that loaded the earlier settings uses the earlier pair"
        );
        assert_eq!(
            secrets::read(pool, delivery::WEBHOOK, second.secrets_revision)
                .unwrap()
                .as_deref(),
            Some("webhook-secret-for-28")
        );
        // The settings cannot be committed: the stored pair stays.
        sqlx::query("CREATE TRIGGER no_settings BEFORE UPDATE ON notification_settings BEGIN SELECT RAISE(ABORT,'refused'); END")
            .execute(pool)
            .await
            .unwrap();
        assert!(
            save(hook("http://192.168.1.5:1880/cc", 2))
                .await
                .0
                .is_server_error()
        );
        let now = Settings::load(pool).await.unwrap();
        assert_eq!(now.secrets_revision, 2);
        assert_eq!(now.webhook.url, "http://192.168.1.5:1880/bbbb");
        assert_eq!(
            secrets::read(pool, delivery::WEBHOOK, now.secrets_revision)
                .unwrap()
                .as_deref(),
            Some("webhook-secret-for-28")
        );
    }

    #[tokio::test]
    async fn two_editors_cannot_mix_addresses_and_credentials() {
        let a = TestApi::start().await;
        let pool = a.db.pool();
        let _files = secrets::test_files(pool);
        let path = "/api/v1/notifications/settings";
        let initial = a.get(path).await.1["settings"].clone();
        assert_eq!(initial["revision"], 0);
        let edit = |owner: &str| {
            let mut s = initial.clone();
            s["webhook"] = json!({"enabled":true, "url":format!("http://192.168.1.5/{owner}"), "auth":"bearer"});
            a.json(
                "POST",
                path,
                json!({"settings":s,"webhook_secret":format!("test-only-credential-{owner}")}),
            )
        };
        let (left, right) = tokio::join!(edit("left"), edit("right"));
        let winner = match (left.0.as_u16(), right.0.as_u16()) {
            (200, 409) => "left",
            (409, 200) => "right",
            codes => panic!("unexpected results: {codes:?}"),
        };
        let mut current = a.get(path).await.1["settings"].clone();
        assert_eq!(current["revision"], 1);
        assert_eq!(
            current["webhook"]["url"],
            format!("http://192.168.1.5/{winner}")
        );
        assert_eq!(
            secrets::read(pool, delivery::WEBHOOK, 1).unwrap(),
            Some(format!("test-only-credential-{winner}"))
        );
        // A stale form with an empty password must not restore its address.
        assert_eq!(
            a.json("POST", path, json!({"settings":initial})).await.0,
            409
        );
        current["language"] = json!("de");
        let (status, answer) = a.json("POST", path, json!({"settings":current})).await;
        assert_eq!(status, 200);
        assert_eq!(answer["revision"], 2);
        assert_eq!(
            a.json("POST", path, json!({"settings":current})).await.0,
            409
        );
        let now = Settings::load(pool).await.unwrap();
        assert_eq!((now.revision, now.secrets_revision), (2, 1));
        assert_eq!(now.language, "de");
    }

    #[tokio::test]
    async fn failed_secret_files_never_become_live_or_prune_older_files() {
        let a = TestApi::start().await;
        let pool = a.db.pool();
        let _files = secrets::test_files(pool);
        let other = TestApi::start().await;
        let _other_files = secrets::test_files(other.db.pool());
        let path = "/api/v1/notifications/settings";
        secrets::write(pool, delivery::SMTP, 0, "legacy-test-password").unwrap();
        assert_eq!(a.get(path).await.1["smtp_password"], true);
        assert_eq!(other.get(path).await.1["smtp_password"], false);
        let save = |body: Value| a.json("POST", path, body);
        assert_eq!(
            save(json!({"settings":{}, "smtp_password":"new-test-password"}))
                .await
                .0,
            200
        );
        sqlx::query("CREATE TRIGGER fail_rotation BEFORE UPDATE ON notification_settings BEGIN SELECT RAISE(ABORT,'refused'); END")
            .execute(pool).await.unwrap();
        assert!(
            save(json!({"settings":{"revision":1}, "webhook_secret":"uncommitted-test-secret"}))
                .await
                .0
                .is_server_error()
        );
        assert!(secrets::exists(pool, delivery::SMTP, 0));
        assert!(secrets::exists(pool, delivery::WEBHOOK, 2));
        sqlx::query("DROP TRIGGER fail_rotation")
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(
            save(json!({"settings":{"revision":1}, "smtp_password":"third-test-password"}))
                .await
                .0,
            200
        );
        let s = Settings::load(pool).await.unwrap();
        assert_eq!((s.revision, s.secrets_revision), (2, 3));
        assert_eq!(a.get(path).await.1["webhook_secret"], false);
        assert!(!secrets::exists(pool, delivery::WEBHOOK, 2));
        assert!(!secrets::exists(pool, delivery::SMTP, 0));
        assert!(secrets::exists(pool, delivery::SMTP, 1));
        assert_eq!(
            secrets::read(pool, delivery::SMTP, 3).unwrap().as_deref(),
            Some("third-test-password")
        );
    }

    #[tokio::test]
    async fn no_secret_leaves_its_file() {
        let a = TestApi::start().await;
        a.with_node().await;
        let pool = a.db.pool();
        rhizo_storage::repo::outbox::configure(&a.db, true, 10000)
            .await
            .unwrap();
        let _files = secrets::test_files(pool);
        let token = "4242:AAH-secret-token-value-123456789";
        let password = "smtp-secret-password-xyz";
        let hook = "webhook-secret-value-0123456789";
        let settings = json!({
            "telegram": true, "recipients": ["42"], "delay_s": 0,
            "email": {"enabled": true, "host": "smtp.example.test", "port": 587, "security": "starttls", "username": "hub", "from": "hub@example.test", "to": ["owner@example.test"]},
            "webhook": {"enabled": true, "url": "http://192.168.1.5:1880/rhizo", "scope": "local", "auth": "hmac"}
        });
        let (code, _) = a.json("POST", "/api/v1/notifications/settings", json!({"settings": settings, "token": token, "smtp_password": password, "webhook_secret": hook})).await;
        assert_eq!(code, 200);
        let s = Settings::load(pool).await.unwrap();
        assert_eq!(
            secrets::read(pool, delivery::SMTP, s.secrets_revision)
                .unwrap()
                .as_deref(),
            Some(password)
        );
        observe(
            pool,
            &s,
            Rule::Leak,
            Object {
                node: Some("node-01".into()),
                component: Some("leak-0".into()),
                ..Object::default()
            },
            true,
            true,
            base().timestamp_millis(),
        )
        .await
        .unwrap();
        record(pool, Fact::DeliveryFailed(1), 1).await.unwrap();
        evidence::export(pool).await.unwrap();
        let row = sqlx::query("SELECT n.*,e.node_id,e.plant_id,e.component_id,e.first_at,e.simulated FROM notifications n LEFT JOIN alert_episodes e ON e.id=n.episode WHERE n.channel='webhook'").fetch_one(pool).await.unwrap();
        let mut seen = vec![
            a.get("/api/v1/notifications/settings").await.1.to_string(),
            a.get("/api/v1/journal?limit=500").await.1.to_string(),
            a.get("/api/v1/notifications/deliveries")
                .await
                .1
                .to_string(),
            a.get("/api/v1/notifications").await.1.to_string(),
            a.get("/api/v1/alerts").await.1.to_string(),
            delivery::payload("test-hub", &s, &row, 0).to_string(),
            delivery::message(&s, &row).1,
        ];
        let csv = a
            .raw(
                axum::http::Request::get("/api/v1/journal?format=csv&limit=500")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await;
        seen.push(
            String::from_utf8_lossy(
                &axum::body::to_bytes(csv.into_body(), 1 << 20)
                    .await
                    .unwrap(),
            )
            .into_owned(),
        );
        for sql in [
            "SELECT coalesce(group_concat(coalesce(body,'')),'') FROM audit_log",
            "SELECT coalesce(group_concat(payload_json),'') FROM pending_cloud_events",
            "SELECT coalesce(group_concat(data),'') FROM observer_events",
            "SELECT coalesce(group_concat(object||recipient),'') FROM notifications",
            "SELECT settings FROM notification_settings",
        ] {
            seen.push(
                sqlx::query_scalar::<_, String>(sql)
                    .fetch_one(pool)
                    .await
                    .unwrap(),
            );
        }
        for text in &seen {
            for secret in [token, "AAH-secret", password, hook] {
                assert!(
                    !text.contains(secret),
                    "a secret leaked into: {}",
                    &text[..text.len().min(200)]
                );
            }
        }
    }
}
