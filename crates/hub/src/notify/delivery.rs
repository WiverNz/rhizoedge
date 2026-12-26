use super::*;

pub(super) const TOKEN: &str = "local/secrets/telegram";
pub(super) fn save(token: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all("local/secrets")?;
    let tmp = format!("{TOKEN}.{}", Uuid::new_v4());
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut f = options.create_new(true).write(true).open(&tmp)?;
    f.write_all(token.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(tmp, TOKEN)
}

enum Outcome {
    Sent,
    Retry(i64),
    Failed,
}
trait Provider {
    async fn send(&self, recipient: &str, message: &str) -> Outcome;
}
struct Telegram(reqwest::Client);
impl Provider for Telegram {
    async fn send(&self, recipient: &str, message: &str) -> Outcome {
        let Ok(token) = std::fs::read_to_string(TOKEN) else {
            return Outcome::Failed;
        };
        // A file written by hand usually ends with a line break.
        let token = token.trim();
        let Ok(mut response)=self.0.post(format!("https://api.telegram.org/bot{token}/sendMessage")).json(&json!({"chat_id":recipient,"text":message,"link_preview_options":{"is_disabled":true}})).send().await else{return Outcome::Retry(0)};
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

fn message(s: &Settings, r: &sqlx::sqlite::SqliteRow) -> String {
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
    let label = match r.get::<&str, _>("kind") {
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
        _ => ["Hub"; 4],
    };
    format!(
        "Rhizo Edge · {} · {} ({}) · {}{}",
        words[stage],
        label[index],
        r.get::<&str, _>("kind"),
        r.get::<&str, _>("object"),
        link
    )
}

async fn process(pool: &SqlitePool, now: i64, provider: &impl Provider) -> Result<()> {
    let s = Settings::load(pool).await?;
    if !s.telegram {
        return Ok(());
    }
    let row=sqlx::query("SELECT * FROM notifications WHERE channel='telegram' AND status='pending' AND due<=? AND (?=0 OR severity='critical' OR stage='test') ORDER BY severity='critical' DESC,due,id LIMIT 1").bind(now).bind(s.quiet(now)).fetch_optional(pool).await?;
    let Some(r) = row else { return Ok(()) };
    let id: i64 = r.get("id");
    let recipient: &str = r.get("recipient");
    let attempts: i64 = r.get("attempts");
    let outcome = if !s.recipients.iter().any(|v| v == recipient) {
        Outcome::Failed
    } else {
        provider.send(recipient, &message(&s, &r)).await
    };
    let (state, delay) = match outcome {
        Outcome::Sent => ("sent", 0),
        Outcome::Retry(after) if attempts < 7 => ("pending", after.max(30 << attempts)),
        _ => ("failed", 0),
    };
    let mut tx = pool.begin().await?;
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

/// Deliver queued messages independently of control.
pub async fn run(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> std::result::Result<(), String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .min_tls_version(reqwest::tls::Version::TLS_1_3)
        .timeout(Duration::from_secs(8))
        .build();
    loop {
        tokio::select! {
        _=stop.changed()=>return Ok(()),
        _=tokio::time::sleep(Duration::from_secs(1))=>{
        if let Ok(ref http)=client && process(db.pool(),clock.now().timestamp_millis(),&Telegram(http.clone())).await.is_err(){tracing::warn!("delivery queue unavailable");}
        }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    struct Fake(bool);
    impl Provider for Fake {
        async fn send(&self, _: &str, msg: &str) -> Outcome {
            assert!(msg.contains("node.offline"));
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
