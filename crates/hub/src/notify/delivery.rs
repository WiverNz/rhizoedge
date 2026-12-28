use super::*;
use std::sync::Arc;

/// Provider secrets, each in its own file beside the database and never in
/// SQLite, synchronization, events, exports or API answers. The names below
/// are files in [`dir`].
pub(super) const TOKEN: &str = "telegram";
pub(super) const SMTP: &str = "smtp";
pub(super) const WEBHOOK: &str = "webhook";

/// `local/secrets` under the Hub's working directory (its data volume on
/// Docker). Tests use a directory of their own, never the checkout.
pub(super) fn dir() -> &'static std::path::Path {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        if cfg!(test) {
            std::env::temp_dir().join(format!("rhizo-hub-test-secrets-{}", std::process::id()))
        } else {
            std::path::PathBuf::from("local/secrets")
        }
    })
}

/// Whether a secret is saved; never its value.
pub(super) fn exists(name: &str) -> bool {
    dir().join(name).is_file()
}

pub(super) fn save(name: &str, value: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir())?;
    let path = dir().join(name);
    let tmp = dir().join(format!("{name}.{}", Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut f = options.create_new(true).write(true).open(&tmp)?;
    f.write_all(value.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(tmp, path)
}

/// A saved secret. A file written by hand usually ends with a line break.
pub(super) fn secret(name: &str) -> Option<String> {
    let value = std::fs::read_to_string(dir().join(name)).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub(super) enum Outcome {
    Sent,
    Retry(i64),
    Failed,
}

/// One delivery channel. A provider never touches the queue itself.
pub(super) trait Provider {
    const CHANNEL: &'static str;
    fn enabled(s: &Settings) -> bool;
    fn recipients(s: &Settings) -> Vec<String>;
    fn send(
        &self,
        s: &Settings,
        r: &sqlx::sqlite::SqliteRow,
        now: i64,
    ) -> impl std::future::Future<Output = Outcome> + Send;
}

/// What the rest of the notifier needs of a channel, taken from its
/// [`Provider`] so it is stated once (MOD-17): routing, settings validation,
/// test dispatch and the settings page read [`CHANNELS`].
pub(super) struct Channel {
    /// Its name in settings, routes and the `notifications` table.
    pub(super) name: &'static str,
    /// Whether the owner switched it on.
    pub(super) enabled: fn(&Settings) -> bool,
    /// Every destination configured for it, on or not.
    pub(super) recipients: fn(&Settings) -> Vec<String>,
}

const fn channel<P: Provider>() -> Channel {
    Channel {
        name: P::CHANNEL,
        enabled: P::enabled,
        recipients: P::recipients,
    }
}

/// Every channel, the default (a route with no channel) first. A new
/// provider is its module, its `Provider` impl, one row here and its worker.
pub(super) const CHANNELS: &[Channel] = &[
    channel::<Telegram>(),
    channel::<Email>(),
    channel::<Webhook>(),
];

/// The channel of a name; the default for an empty one, `None` for an unknown.
pub(super) fn channel_named(name: &str) -> Option<&'static Channel> {
    if name.is_empty() {
        return CHANNELS.first();
    }
    CHANNELS.iter().find(|c| c.name == name)
}

/// Telegram Bot API. `base` and `token` are fixed in production (the public
/// API and the saved token file); tests point them at a local server.
pub(super) struct Telegram {
    pub(super) client: reqwest::Client,
    pub(super) base: String,
    pub(super) token: Option<String>,
}
impl Telegram {
    pub(super) fn new(client: reqwest::Client) -> Self {
        Self {
            client,
            base: "https://api.telegram.org".into(),
            token: None,
        }
    }
}
impl Provider for Telegram {
    const CHANNEL: &'static str = "telegram";
    fn enabled(s: &Settings) -> bool {
        s.telegram
    }
    fn recipients(s: &Settings) -> Vec<String> {
        s.recipients.clone()
    }
    async fn send(&self, s: &Settings, r: &sqlx::sqlite::SqliteRow, _: i64) -> Outcome {
        let Some(token) = self.token.clone().or_else(|| secret(TOKEN)) else {
            return Outcome::Failed;
        };
        let text = message(s, r).1;
        let Ok(mut response)=self.client.post(format!("{}/bot{token}/sendMessage", self.base)).json(&json!({"chat_id":r.get::<&str,_>("recipient"),"text":text,"link_preview_options":{"is_disabled":true}})).send().await else{return Outcome::Retry(0)};
        let code = response.status().as_u16();
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(bytes)) if body.len() + bytes.len() <= 65536 => body.extend(bytes),
                Ok(None) => break,
                _ => return Outcome::Retry(0),
            }
        }
        telegram_result(code, &body)
    }
}

/// SMTP. `roots` replaces the platform trust store in tests only; `timeout`
/// bounds one whole session (30 s in production).
pub(super) struct Email {
    pub(super) roots: Option<rustls::RootCertStore>,
    pub(super) timeout: Duration,
}
impl Provider for Email {
    const CHANNEL: &'static str = "email";
    fn enabled(s: &Settings) -> bool {
        s.email.enabled
    }
    fn recipients(s: &Settings) -> Vec<String> {
        s.email.to.clone()
    }
    async fn send(&self, s: &Settings, r: &sqlx::sqlite::SqliteRow, now: i64) -> Outcome {
        let password = secret(SMTP);
        if !s.email.username.is_empty() && password.is_none() {
            return Outcome::Failed;
        }
        let (subject, text) = message(s, r);
        let to: &str = r.get("recipient");
        let content = super::smtp::message(&s.email.from, to, &subject, &text, r.get("id"), now);
        super::smtp::send(
            &s.email,
            password.as_deref(),
            to,
            &content,
            self.roots.clone(),
            self.timeout,
        )
        .await
    }
}

pub(super) struct Webhook {
    pub(super) hub_id: String,
    /// Test only: deliver to these addresses without resolution or scope
    /// check, to stand in for a slow or hanging endpoint on loopback.
    #[cfg(test)]
    pub(super) pinned: Option<Vec<std::net::SocketAddr>>,
    pub(super) timeout: Duration,
}
impl Provider for Webhook {
    const CHANNEL: &'static str = "webhook";
    fn enabled(s: &Settings) -> bool {
        s.webhook.enabled
    }
    fn recipients(_: &Settings) -> Vec<String> {
        vec!["webhook".into()]
    }
    async fn send(&self, s: &Settings, r: &sqlx::sqlite::SqliteRow, now: i64) -> Outcome {
        let body = payload(&self.hub_id, s, r, now).to_string();
        #[cfg(test)]
        if let (Some(addrs), Ok(url)) = (&self.pinned, reqwest::Url::parse(&s.webhook.url)) {
            let host = url.host_str().unwrap_or_default().to_owned();
            return super::webhook::deliver(
                &s.webhook,
                secret(WEBHOOK).as_deref(),
                &url,
                &host,
                addrs,
                r.get("id"),
                body.as_bytes(),
                now,
                self.timeout,
            )
            .await;
        }
        super::webhook::send(
            &s.webhook,
            secret(WEBHOOK).as_deref(),
            r.get("id"),
            body.as_bytes(),
            now,
            self.timeout,
        )
        .await
    }
}

/// Version 1 of the webhook body. Identifiers, codes and times only: the
/// receiver localizes. No recipient, secret or raw evidence.
pub(super) fn payload(hub: &str, s: &Settings, r: &sqlx::sqlite::SqliteRow, now: i64) -> Value {
    json!({
        "schema_version": 1,
        "type": "rhizo.notification",
        "hub_id": hub,
        "notification_id": r.get::<i64,_>("id"),
        "episode_id": r.get::<Option<&str>,_>("episode"),
        "kind": r.get::<&str,_>("kind"),
        "stage": r.get::<&str,_>("stage"),
        "severity": r.get::<&str,_>("severity"),
        "object": r.get::<&str,_>("object"),
        "node_id": r.get::<Option<&str>,_>("node_id"),
        "plant_id": r.get::<Option<&str>,_>("plant_id"),
        "component_id": r.get::<Option<&str>,_>("component_id"),
        "first_at": r.get::<Option<i64>,_>("first_at"),
        "created_at": r.get::<i64,_>("created"),
        "sent_at": now,
        "simulated": r.get::<Option<bool>,_>("simulated").unwrap_or(false),
        "message": message(s, r).1,
        "link": (!s.hub_url.is_empty()).then(|| format!("{}/#/notifications", s.hub_url.trim_end_matches('/'))),
    })
}

fn telegram_result(code: u16, body: &[u8]) -> Outcome {
    let data = serde_json::from_slice::<Value>(body).unwrap_or_default();
    match code {
        200 if data["ok"] == true => Outcome::Sent,
        429 => Outcome::Retry(
            data["parameters"]["retry_after"]
                .as_i64()
                .unwrap_or(60)
                .clamp(1, 86400),
        ),
        400..=499 => Outcome::Failed,
        _ => Outcome::Retry(0),
    }
}

/// Subject and full text, localized at delivery time from stored codes.
pub(super) fn message(s: &Settings, r: &sqlx::sqlite::SqliteRow) -> (String, String) {
    let words = match s.language.as_str() {
        "de" => ["Alarm", "Behoben", "Erinnerung", "Test", "Kritisch"],
        "ru" => [
            "Проблема",
            "Устранено",
            "Напоминание",
            "Проверка",
            "Критично",
        ],
        "es" => ["Alerta", "Resuelta", "Recordatorio", "Prueba", "Crítica"],
        _ => ["Alert", "Resolved", "Reminder", "Test", "Critical"],
    };
    let stage = match r.get::<&str, _>("stage") {
        "resolved" => 1,
        "reminder" => 2,
        "test" => 3,
        _ if r.get::<&str, _>("severity") == "critical" => 4,
        _ => 0,
    };
    let link = if s.hub_url.is_empty() {
        String::new()
    } else {
        format!("\n{}/#/notifications", s.hub_url.trim_end_matches('/'))
    };
    let index = match s.language.as_str() {
        "de" => 1,
        "ru" => 2,
        "es" => 3,
        _ => 0,
    };
    let label = label(r.get::<&str, _>("kind")).unwrap_or(["Hub"; 4]);
    let subject = format!("Rhizo Edge · {} · {}", words[stage], label[index]);
    let text = format!(
        "{subject} ({}) · {}{}",
        r.get::<&str, _>("kind"),
        r.get::<&str, _>("object"),
        link
    );
    (subject, text)
}

/// One attempt of the next due job of this provider's channel.
pub(super) async fn process<P: Provider>(pool: &SqlitePool, now: i64, provider: &P) -> Result<()> {
    let s = Settings::load(pool).await?;
    if !P::enabled(&s) {
        return Ok(());
    }
    let row=sqlx::query("SELECT n.*,e.node_id,e.plant_id,e.component_id,e.first_at,e.simulated FROM notifications n LEFT JOIN alert_episodes e ON e.id=n.episode WHERE n.channel=? AND n.status='pending' AND n.due<=? AND (?=0 OR n.severity='critical' OR n.stage='test') ORDER BY n.severity='critical' DESC,n.due,n.id LIMIT 1").bind(P::CHANNEL).bind(now).bind(s.quiet(now)).fetch_optional(pool).await?;
    let Some(r) = row else { return Ok(()) };
    let id: i64 = r.get("id");
    let recipient: &str = r.get("recipient");
    let attempts: i64 = r.get("attempts");
    let outcome = if !P::recipients(&s).iter().any(|v| v == recipient) {
        Outcome::Failed
    } else {
        provider.send(&s, &r, now).await
    };
    let (state, delay) = match outcome {
        Outcome::Sent => ("sent", 0),
        Outcome::Retry(after) if attempts < 7 => ("pending", after.max(30 << attempts)),
        _ => ("failed", 0),
    };
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("INSERT INTO notification_log(delivery,at,outcome) VALUES(?,?,?)")
        .bind(id)
        .bind(now)
        .bind(state)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE notifications SET attempts=attempts+1,status=?,due=? WHERE id=? AND status='pending'").bind(state).bind(now+delay*1000).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    if state == "failed" {
        record(pool, Fact::DeliveryFailed(id), now).await?;
    }
    Ok(())
}

pub(super) async fn worker<P: Provider>(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    mut stop: tokio::sync::watch::Receiver<bool>,
    provider: P,
) {
    loop {
        tokio::select! {
            _ = stop.changed() => return,
            () = tokio::time::sleep(Duration::from_secs(1)) => {
                if process(db.pool(), clock.now().timestamp_millis(), &provider).await.is_err() {
                    tracing::warn!(channel = P::CHANNEL, "delivery queue unavailable");
                }
            }
        }
    }
}

/// Deliver queued messages independently of control. One worker per channel,
/// so a slow SMTP server does not hold back Telegram or a webhook.
pub async fn run(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    hub_id: String,
    stop: tokio::sync::watch::Receiver<bool>,
) -> std::result::Result<(), String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .min_tls_version(reqwest::tls::Version::TLS_1_3)
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;
    let telegram = Arc::new(Telegram::new(client));
    let email = Arc::new(Email {
        roots: None,
        timeout: Duration::from_secs(30),
    });
    let webhook = Arc::new(Webhook {
        hub_id,
        #[cfg(test)]
        pinned: None,
        timeout: Duration::from_secs(8),
    });
    tokio::join!(
        supervised(db.clone(), clock.clone(), stop.clone(), telegram),
        supervised(db.clone(), clock.clone(), stop.clone(), email),
        supervised(db, clock, stop, webhook),
    );
    Ok(())
}

/// Restart a channel's worker after a panic, after a pause, so one broken
/// provider neither ends delivery for good nor spins. Other channels and the
/// rest of the Hub never see it: the worker is its own task.
pub(super) async fn supervised<P: Provider + Send + Sync + 'static>(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    stop: tokio::sync::watch::Receiver<bool>,
    provider: Arc<P>,
) {
    loop {
        let task = tokio::spawn(worker(
            db.clone(),
            clock.clone(),
            stop.clone(),
            ArcProvider(provider.clone()),
        ));
        match task.await {
            Ok(()) => return,
            Err(e) if e.is_panic() => {
                tracing::error!(channel = P::CHANNEL, "delivery worker failed; restarting");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(_) => return,
        }
    }
}

struct ArcProvider<P>(Arc<P>);
impl<P: Provider + Send + Sync> Provider for ArcProvider<P> {
    const CHANNEL: &'static str = P::CHANNEL;
    fn enabled(s: &Settings) -> bool {
        P::enabled(s)
    }
    fn recipients(s: &Settings) -> Vec<String> {
        P::recipients(s)
    }
    async fn send(&self, s: &Settings, r: &sqlx::sqlite::SqliteRow, now: i64) -> Outcome {
        self.0.send(s, r, now).await
    }
}

/// The words of an alert or observer kind in English, German, Russian and
/// Spanish, for a message that leaves the Hub. `None` for a kind without its
/// own words; the message then names the Hub.
pub(super) fn label(kind: &str) -> Option<[&'static str; 4]> {
    Some(match kind {
        "node.offline" => [
            "Node unreachable",
            "Node nicht erreichbar",
            "Node недоступен",
            "Node sin conexión",
        ],
        "tank.empty" => [
            "Tank empty",
            "Tank leer",
            "Резервуар пуст",
            "Depósito vacío",
        ],
        "safety.leak" => ["Leak", "Leck", "Протечка", "Fuga"],
        "safety.lockout" => ["Lockout", "Sperre", "Блокировка", "Bloqueo"],
        "component.fault" => [
            "Sensor fault",
            "Sensorfehler",
            "Ошибка датчика",
            "Fallo del sensor",
        ],
        "plant.threshold" => [
            "Plant limits",
            "Pflanzengrenzen",
            "Пороги растения",
            "Límites de planta",
        ],
        "hub.broker" => [
            "MQTT offline",
            "MQTT getrennt",
            "Нет связи с MQTT",
            "MQTT desconectado",
        ],
        "cloud.sync" => [
            "Cloud sync",
            "Cloud-Sync",
            "Синхронизация Cloud",
            "Sincronización Cloud",
        ],
        "camera.unavailable" => [
            "Camera offline",
            "Kamera offline",
            "Камера недоступна",
            "Cámara sin conexión",
        ],
        "config.drift" => [
            "Configuration mismatch",
            "Konfiguration weicht ab",
            "Конфигурация отличается",
            "Configuración distinta",
        ],
        "pump.fault" => [
            "Pump fault",
            "Pumpenfehler",
            "Ошибка насоса",
            "Fallo de bomba",
        ],
        "watering.failure" => [
            "Watering failed or interrupted",
            "Bewässerung fehlgeschlagen oder unterbrochen",
            "Полив не удался или прерван",
            "Riego fallido o interrumpido",
        ],
        "node.watchdog" => [
            "Watchdog reset",
            "Watchdog-Neustart",
            "Перезапуск по watchdog",
            "Reinicio por watchdog",
        ],
        "ota.failure" => [
            "Update failed or rolled back",
            "Update fehlgeschlagen oder zurückgesetzt",
            "Ошибка или откат обновления",
            "Actualización fallida o revertida",
        ],
        "config.failure" => [
            "Configuration rejected",
            "Konfiguration abgelehnt",
            "Конфигурация отклонена",
            "Configuración rechazada",
        ],
        "node.clock" => [
            "Clock out of sync",
            "Uhr nicht synchron",
            "Время не синхронизировано",
            "Reloj sin sincronizar",
        ],
        "node.telemetry" => [
            "Telemetry overdue",
            "Messdaten überfällig",
            "Нет свежей телеметрии",
            "Telemetría atrasada",
        ],
        "component.modbus" => [
            "Modbus fault",
            "Modbus-Fehler",
            "Ошибка Modbus",
            "Fallo de Modbus",
        ],
        "component.crc" => [
            "Repeated CRC errors",
            "Wiederholte CRC-Fehler",
            "Повторные ошибки CRC",
            "Errores CRC repetidos",
        ],
        "component.timeout" => [
            "Repeated timeouts",
            "Wiederholte Zeitüberschreitungen",
            "Повторные тайм-ауты",
            "Tiempos de espera agotados",
        ],
        "component.i2c" => ["I2C fault", "I2C-Fehler", "Ошибка I2C", "Fallo de I2C"],
        "component.calibration" => [
            "Calibration required",
            "Kalibrierung erforderlich",
            "Нужна калибровка",
            "Se necesita calibración",
        ],
        "power.fault" => [
            "Power sensor fault",
            "Fehler der Leistungsmessung",
            "Ошибка датчика питания",
            "Fallo del sensor de energía",
        ],
        "power.voltage" => [
            "Voltage outside limits",
            "Spannung außerhalb der Grenzen",
            "Напряжение вне диапазона",
            "Tensión fuera de rango",
        ],
        "power.current" => [
            "Current outside limits",
            "Strom außerhalb der Grenzen",
            "Ток вне диапазона",
            "Corriente fuera de rango",
        ],
        "pump.timer" => [
            "Pump timer tripped",
            "Pumpentimer ausgelöst",
            "Сработал таймер насоса",
            "Temporizador de bomba activado",
        ],
        "pump.supply_cut" => [
            "Pump supply cut",
            "Pumpenstrom abgeschaltet",
            "Питание насоса отключено",
            "Alimentación de bomba cortada",
        ],
        "observer.unprocessed" => [
            "Record could not be processed",
            "Eintrag nicht verarbeitet",
            "Запись не обработана",
            "Registro sin procesar",
        ],
        "hub.test" => [
            "Test message",
            "Testnachricht",
            "Проверочное сообщение",
            "Mensaje de prueba",
        ],
        "scale.unavailable" => [
            "Scale not answering",
            "Waage antwortet nicht",
            "Весы не отвечают",
            "La balanza no responde",
        ],
        "scale.overload" => [
            "Scale overloaded",
            "Waage überlastet",
            "Весы перегружены",
            "Balanza sobrecargada",
        ],
        "scale.unstable" => [
            "Scale reading unstable",
            "Waagenwert instabil",
            "Показания весов нестабильны",
            "Lectura de balanza inestable",
        ],
        "reservoir.low" => [
            "Reservoir almost empty",
            "Vorratsbehälter fast leer",
            "Резервуар почти пуст",
            "Depósito casi vacío",
        ],
        "reservoir.unusual_loss" => [
            "Unusual loss of reservoir water",
            "Ungewöhnlicher Wasserverlust im Behälter",
            "Необычная потеря воды в резервуаре",
            "Pérdida inusual de agua del depósito",
        ],
        "watering.not_delivered" => [
            "Expected water not detected",
            "Erwartetes Wasser nicht festgestellt",
            "Ожидаемая подача воды не обнаружена",
            "No se detectó el agua esperada",
        ],
        "power.energy_low" => [
            "Estimated energy of the power source is low",
            "Geschätzte Energie der Stromquelle ist niedrig",
            "Расчётный запас энергии источника питания низкий",
            "La energía estimada de la fuente de alimentación es baja",
        ],
        "node.wake_failures" => [
            "Node woke several times without reaching the Hub",
            "Node ist mehrmals aufgewacht, ohne den Hub zu erreichen",
            "Node несколько раз просыпался и не смог связаться с Hub",
            "El Node despertó varias veces sin llegar al Hub",
        ],
        "power.budget" => [
            "Energy use above the daily budget",
            "Energieverbrauch über dem Tagesbudget",
            "Потребление энергии выше суточного бюджета",
            "Consumo de energía por encima del presupuesto diario",
        ],
        "power.gauge" => [
            "Battery gauge not set up for this battery",
            "Akkumesser nicht für diesen Akku eingerichtet",
            "Измеритель заряда не настроен под этот аккумулятор",
            "Medidor de batería no configurado para esta batería",
        ],
        "power.supply_range" => [
            "Supply voltage outside the set range",
            "Versorgungsspannung außerhalb des Bereichs",
            "Напряжение питания вне заданного диапазона",
            "Tensión de alimentación fuera del rango",
        ],
        "scale.check_calibration" => [
            "Scale module changed by its buttons: check the calibration",
            "Waagenmodul über seine Tasten geändert: Kalibrierung prüfen",
            "Модуль весов изменён кнопками: проверьте калибровку",
            "Módulo de balanza cambiado con sus botones: compruebe la calibración",
        ],
        "scale.module_tare" => [
            "Tare button pressed on the scale module",
            "Tara-Taste am Waagenmodul gedrückt",
            "На модуле весов нажата кнопка tare",
            "Botón de tara pulsado en el módulo de balanza",
        ],
        "scale.module_calibrated" => [
            "Scale module calibrated itself",
            "Waagenmodul hat sich selbst kalibriert",
            "Модуль весов откалибровал себя сам",
            "El módulo de balanza se calibró a sí mismo",
        ],
        "dose.mismatch" => [
            "Measured dose differs from the estimate",
            "Gemessene Menge weicht von der Schätzung ab",
            "Измеренная доза отличается от расчётной",
            "La dosis medida difiere de la estimada",
        ],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// MOD-17: each channel is registered once, by its provider's own name,
    /// the default first; names in settings resolve through the registry.
    #[test]
    fn every_channel_is_registered_once() {
        let names: Vec<&str> = CHANNELS.iter().map(|c| c.name).collect();
        assert_eq!(names, [Telegram::CHANNEL, Email::CHANNEL, Webhook::CHANNEL]);
        assert_eq!(names, ["telegram", "email", "webhook"]);
        assert_eq!(channel_named("").map(|c| c.name), Some("telegram"));
        assert!(channel_named("sms").is_none());
        let mut s = Settings::default();
        s.webhook.enabled = true;
        let webhook = channel_named("webhook").unwrap();
        assert!((webhook.enabled)(&s));
        assert_eq!((webhook.recipients)(&s), ["webhook"]);
    }
    struct Fake(bool);
    impl Provider for Fake {
        const CHANNEL: &'static str = "telegram";
        fn enabled(s: &Settings) -> bool {
            s.telegram
        }
        fn recipients(s: &Settings) -> Vec<String> {
            s.recipients.clone()
        }
        async fn send(&self, s: &Settings, r: &sqlx::sqlite::SqliteRow, _: i64) -> Outcome {
            assert!(message(s, r).1.contains("node.offline"));
            if self.0 {
                telegram_result(200, br#"{"ok":true}"#)
            } else {
                telegram_result(429, br#"{"parameters":{"retry_after":45}}"#)
            }
        }
    }
    #[tokio::test]
    async fn retry_and_quiet() {
        let db = rhizo_storage::HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        let pool = db.pool();
        let s = Settings {
            telegram: true,
            recipients: vec!["42".into()],
            zone: "Europe/Berlin".into(),
            quiet_start: 23,
            quiet_end: 7,
            delay_s: Some(0),
            ..Settings::default()
        };
        assert!(s.quiet(0));
        sqlx::query("UPDATE notification_settings SET settings=?")
            .bind(json!(s).to_string())
            .execute(pool)
            .await
            .unwrap();
        let object = || Object {
            node: Some("n".into()),
            ..Object::default()
        };
        observe(pool, &s, Rule::Offline, object(), true, false, 0)
            .await
            .unwrap();
        process(pool, 0, &Fake(false)).await.unwrap();
        let noon = 43200000;
        process(pool, noon, &Fake(false)).await.unwrap();
        process(pool, noon + 44000, &Fake(true)).await.unwrap();
        process(pool, noon + 45000, &Fake(true)).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT attempts FROM notifications WHERE channel='telegram' AND status='sent'"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            2
        );
        // Every attempt, the retry and the success, is in the attempt log.
        assert_eq!(
            sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT group_concat(outcome) FROM notification_log ORDER BY id"
            )
            .fetch_one(pool)
            .await
            .map(|v| String::from_utf8(v).unwrap())
            .unwrap(),
            "pending,sent"
        );
        observe(
            pool,
            &s,
            Rule::Offline,
            Object {
                simulated: true,
                ..object()
            },
            true,
            true,
            noon,
        )
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM notifications WHERE channel='telegram'"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            1
        );
        observe(
            pool,
            &s,
            Rule::Offline,
            object(),
            false,
            false,
            noon + 46000,
        )
        .await
        .unwrap();
        observe(pool, &s, Rule::Offline, object(), true, false, noon + 47000)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM notifications WHERE status='suppressed'"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            1
        );
    }
}
